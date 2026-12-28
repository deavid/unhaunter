# Theo v3 Architecture — Blueprint-Driven Senior Investigator

> **Status:** Design North Star (2026-12-26)
> **Scope:** Replaces the reactive 9.5k-line `autopilot/tactics.rs` monolith with a clean, modular, declarative architecture for **Theo** (the autonomous in-field squadmate, mentor alongside **Emma** the Walkie Lady, and headless CI campaign tester).

---

## 1. North Star & Role

Unhaunter is a game about **information retrieval and good usage of available information**.

Novice players (and Theo v2) behave nervously: sprinting everywhere, burning stamina, flipping random switches, jumping at partial readings, and looping between rooms. Senior players move **calmly** — rarely sprinting unless covering long safe stretches or fleeing real danger — plan deliberate roams, build a mental baseline, contrast anomalies against that baseline, stage physical instruments on the breach, and only escalate to risky containment (haunted object shepherding) when the map actually demands it.

Theo serves three roles with **one** brain:
1. **In-field squadmate (Co-op):** Works alongside humans, speaks his plan cleanly on **Squad Radio**, respects teammate lights/Journal marks, and accepts soft time-bounded callouts without ever losing strategic autonomy.
2. **Field mentor (Onboarding / Campaign):** Alongside **Emma** (the Walkie-Talkie Lady on radio from HQ/Van), demonstrates the real Unhaunter loop in the field — calm pacing, safe-room prep, contrast sweeps, tool staging.
3. **Autonomous QA / Campaign tester:** Runs headless at 60 Hz (`--headless-client`) across campaign maps (`01A`–`05C`) to produce repeatable win-rate and telemetry forensics.

---

## 2. Information Contract (Strict Fair-Play Boundary)

Theo will never parse rendered pixels, so we accept that limitation cleanly and give him the exact same architectural knowledge a player should have on the Van monitor.

### Allowed Pre-Mission (`ArchitecturalBlueprint`)
Derived purely from static map topology (`BoardTopology`, `BoardCollisionField`, `RoomTopology`, static door/stair placements):
- Rooms (names, interior tiles, centroids, area).
- Walls & static walkability (`player_free` / `stair_offset`).
- **Door locations** (which rooms/exterior they connect) — **NOT** open/closed state until seen.
- **Stair locations** (which floors/rooms they connect).
- Exterior van/staging position.

### Discovered Fairly In-Field (`WorldBelief`)
- Door open/closed state (when seen in `VisibilityData`).
- Light switches, breakers, and hiding spots (when seen in `VisibilityData`).
- Furniture / obstacles (when encountered/seen).
- Instrument readings (Thermometer, EMF, Geiger CPM, UV, Red Torch, Spirit Box, EVP Recorder, Videocam NV) — with timestamps and positions so stale readings can be overwritten!
- Haunted objects (when spotted with UV/NV/RL).
- `GhostBreach` and `GhostSprite` (only when genuinely visible in `VisibilityData` LoS within realistic range and sustained sight).
- Audio cues (roars, footsteps, door slams, walkie events).
- Shared `GhostGuess` Journal marks (distinguishing self-measured vs. teammate-marked).
- Teammate positions, active tools, and **Squad Radio** broadcasts.

### Strictly Forbidden (Never Read by Theo)
- Unseen `GhostBreach` or `GhostSprite` coordinates.
- Ghost type/class, owned evidences, `rage`, `rage_limit`, `hunt_count`, or `hunting` timers.
- Unseen door open/closed states, unseen breaker state, or unseen haunted object locations.
- Server-only debug endpoints (`GET /debug/ghost`).

---

## 3. Three-Layer Architecture (Zero Actuator Tug-of-War)

Instead of one 9.5k-line imperative loop where dozens of timers fight over movement, switches, and tools, Theo v3 is strictly split into **three layers**:

```text
┌────────────────────────────────────────────────────────────────┐
│  Layer 3: Declarative GOAP Director (P0–P3 Dependency Graph)   │
│  Reads WorldBelief + ArchitecturalBlueprint + LastSkillResult  │
│  Selects ONE active Skill + optional opportunistic P3 intents  │
│  Narrates plan changes on Squad Radio                          │
├────────────────────────────────────────────────────────────────┤
│  Layer 2: Self-Contained Skills (~100–250 LOC each)            │
│  tick(ctx) -> Running | Succeeded | Failed(reason)             │
│  Strictly ONE Skill owns the actuators on any tick!            │
│  PackKit | ExecuteRoam | StageTool | ObserveBreach |           │
│  FindAndMoveHaunted | CraftRepellent | BaitAndExpel |          │
│  SurviveHunt | RecoverInVan | ReturnToVanAndEnd                │
├────────────────────────────────────────────────────────────────┤
│  Layer 1: Navigator & Actuators ("Hands & Feet")               │
│  Reuses unnavigation-plugin waypoint/stair pathing             │
│  go_to(pos) -> Moving | Arrived | Blocked(reason)              │
│  Calm vs Sprint policy | HumanPaceLimiter (<= 3 Hz discrete)   │
│  Purposeful full-range aim | Single-owner belt/tool control    │
└────────────────────────────────────────────────────────────────┘
```

### Core Invariants
1. **Single actuator owner:** On any frame, exactly **one** `Skill` emits desired movement, aim, interact, and gear actions. Two subsystems can never disco-ball a light switch or fight over a flashlight.
2. **Blueprint-powered navigation:** Higher layers never compute stair offsets, door-lip margins, or blind straight-line fallbacks. They ask `Navigator::go_to(room_or_tile)` and react cleanly to `Moving | Arrived | Blocked`.
3. **Opportunistic P3 satisfaction:** Low-priority goals (e.g., `desired_light(hub_room) = ON`) are **never** chased across the map during a P1 objective. They are declared as passive intents and satisfied *in passing* only when Theo is already within a short detour (`<= ~2.5` tiles) of that switch.
4. **Co-op autonomy guardrail:** Teammate Squad Radio callouts update soft beliefs/hints (bounded TTL) inside `WorldBelief` — they never permanently hijack the Director's mission goal.

---

## 4. Declarative Goal Dependency Graph & Priorities

- **P0 — Survival (Immediate Interrupt):**
  - `StayAlive`: hunt warning / active hunt / hunt damage → `SurviveHunt` (triage: clear exit → Van; deep & unseen → douse electronics + hide in non-breach spot; spotted/damaged → pop Sage + **dribble** / break LoS).
  - `SafeVitals`: critical HP / sanity `< 55%` / high asphyxia (with proper hysteresis) → `RecoverInVan`.
- **P1 — Core Mission Loop (Dependency Mesh):**
  - `CleanseMission` ← `GhostExpelled` ← `BaitAndExpel`
  - `GhostExpelled` ← `HasUsableRepellent` ← `CraftRepellent(deduced_ghost)`
  - `UniqueGhostDeduced` ← `DiscriminatingEvidence` (from staged & active tools)
  - `DiscriminatingEvidence` ← `GhostContainedOrLocated` (optional: `FindAndMoveHaunted` when `floodfill(depth=12)` shows ghost roams too wide to spray from one spot)
  - `BreachLocalized` ← `IterativeContrastRoams` (3–4 roams) OR `ConfirmedBreachSighting`
  - `Equipped` ← `PackKit`
- **P2 — Tactical Enablers:**
  - `HalfwaySafeRoom`: a non-breach room roughly halfway between Van and Breach with hiding spot(s) and light ON.
  - `BreakerRestored`: consider hitting the breaker ON during Roam 1 if power is off and the breaker is known/nearby (with strict single-flip cooldown).
- **P3 — Opportunistic Comfort & Hygiene (In-Passing Only):**
  - `LitTransitSpine`: turn ON switches in the top 2–3 highest **Van-to-all-rooms transit centrality** rooms/corridors (computed pre-mission on `ArchitecturalBlueprint`), respecting:
    - Fuse budget (`<= 3` lit hub/safe rooms).
    - Never lighting the breach room or a room where a teammate is using dark tools.
    - Respecting `LightsOffHere` radio callouts (`60s` suppression).
    - Per-switch cooldown (`15s`).

---

## 5. Pre-Mission Blueprint Analysis (<1 ms on load)

When a map loads, Theo builds an `ArchitecturalBlueprint` from static geometry:
1. **Room Graph:** Nodes = rooms + exterior; Edges = doors (with world coords, floor) and stairs (with origin/landing floors and open axis).
2. **Transit Centrality (Betweenness from Van):** Compute shortest paths from the Van/exterior to every room. Count how many paths traverse each room. The top 2–3 rooms become the **Natural Transit Spine** — the exact central hubs/corridors worth keeping lit on *any* map without hardcoded room names.
3. **Halfway Safe Room Candidate:** Once the breach is localized, pick a non-breach room near the Van ↔ Breach midpoint along the transit spine (preferring rooms with known hiding spots once discovered).
4. **Planned Roam Route:** Order target rooms into a smooth, non-backtracking tour across corridors and floors (minimizing unnecessary stair transitions).

---

## 6. The 5-Stage Senior Investigator Playbook

### Stage 1 — Calm Iterative Contrast-Filtered Roams (3–4 Roams → Breach)
- **Calm pacing:** Walk during normal scans so instruments (Thermometer, EMF, Geiger) actually settle.
- **Roam 1 (Baseline):** Execute the planned full-building corridor/zone tour. Record fresh readings across zones — do **not** declare a breach just from stepping 2 tiles inside and seeing `12°C`. Compute the map's **ambient baseline** (median/typical `temp`, `EMF`, `CPM`).
- **Contrast Filter:** After each roam finishes, take the **top 20th percentile** of anomalous signal vs. baseline (e.g., `< 9°C`, `EMF 4+`, `400+ cpm`, strongest local contrast).
- **Roams 2–4 (Refinement):** Plan the next roam **strictly over the top 20% hot/cold zones**, ignoring the boring 80%. **Overwrite old readings** with fresh measurements — don't trust stale data.
- **Interrupt Rule:** Finish each planned roam to completion unless interrupted by high-priority new info (sustained clear `GhostBreach` sighting, Squad Radio `BreachHere`, or P0 survival).

### Stage 2 — Physical Tool Staging on the Breach
Once the breach is localized, physically stage passive/active instruments so the whole squad (and Van `Sensors`) benefits:
- **Thermometer:** Hold on breach (tracking **`dT/dt`** for the `4.17s` `temp_l2` ring-buffer lag — don't falsely rule out Freezing after just 5s!) → drop on breach (require `>= 30–40s` soak before soft-eliminating `FreezingTemp`).
- **EMF Meter:** Should already be read during roams → drop on breach (if not EMF 5, lean No).
- **Geiger Counter:** Drop on breach (recover later if needed).
- **EVP Recorder:** Drop on breach (`< 2.0` tiles to ghost).
- **Spirit Box:** Drop on breach **in the dark** (lights off + door closed + belt `Flashlight` explicitly **OFF**!). If the room still fails the light check, place it in the **nearest adjacent room** that passes darkness.
- **NV Video Camera:** Aim/shine at the breach for **~10s**, pan slightly to check for `Floating Orbs`.
- **Distinct drop ring:** Always place dropped tools on distinct `player_free` tiles in a **`0.7..1.8` tile ring** around `breach_pos` (avoids `0.5`-tile floor drop obstruction!).
- **Van Feeds & Emma Yield:** Read fair Van `Activity` (`p90` floor bars) and `Sensors` feeds when `in_truck == true`; suppress non-P0 Squad Radio lines while Emma (`walkie_active`) is speaking.

### Stage 3 — Containment Check (`floodfill(depth = 12)`) & Haunted Object Shepherding
- **Do we need to herd?** Evaluate where ghost activity/readings occur relative to a **`depth = 12` walkable floodfill** centered on the breach (traversing closed interior doors as passable since ghosts phase through doors!). If the ghost is already contained in that zone (small maps, or cooperative ghost), **skip herding**.
- **CRITICAL Polarity Rule (Verified in `sampler.rs`, `movement.rs`, `object_charge.rs`):**
  - **`Attractive` objects (revealed by `UVTorch` green glow):** Haul **INWARD** to interior room tiles near the breach — **spaced ~3–8 tiles apart** (prevents a single ghost pass from discharging all of them at once, and NEVER drop outside `room_tiles` or it adds permanent removal anger!).
  - **`Repulsive` objects (invisible under UV; revealed by `RedTorch` ink-dark or ambiguously by `Videocam` IR):** **NEVER bring inward!** Charged `Repulsive` objects near the breach add `+12 rage/sec`! If found near the breach, evict them **OUTWARD (`> 12` tiles away, still inside an interior room)**.
  - Then run remaining ghost-contact checks (`UV`, `Red Light`) with a **clear exit path at all times**.

### Stage 4 — Expulsion & Hunt "Matador Dribbling"
- **Normal spray:** Approach the breach/ghost when contained and same-floor presence is confirmed.
- **Alternate:** If the ghost hangs out in another room/floor, go to it; if it refuses to cooperate, **bait a hunt** near a loopable corridor and drop/spray the bottle in its face.
- **Matador Dribbling during Hunts:** Because ghosts phase through walls and tables while players collide with `!player_free` furniture, avoid tight loops around small tables. Instead, execute **90° orthogonal sidesteps** in wide corridors (`>= 2.5` walkable tiles) as the ghost commits a lunge (`dist < ~3.5–4.5` tiles), using `SageBundle` (Ch5+) or `RedTorch` (`Charging` zeroes `ghost.warp`) to break chase.

### Stage 5 — Senior Player Telemetry (Ground-Truth Calibration)
We can record human play sessions (David playing alongside Theo) with compact ~6 Hz CSV telemetry (`walk/sprint ratio`, `room dwell`, `roam order`, `switch flips`, `tool staging time`) to compare Theo's pacing and efficiency directly against real senior gameplay.

---

## 7. Migration Strategy (Zero Destructive Rewrite)

We keep the existing `autopilot/` working until **Theo v3** is proven:
1. Build Theo v3 in a clean sibling module tree: `crates/unagent-plugin/src/theo/` (`blueprint.rs`, `belief.rs`, `navigator.rs`, `planner.rs`, `skills/`, `radio.rs`, `mod.rs`).
2. Add pure unit tests for every layer (`blueprint` centrality/graph, `belief` contrast filtering/top-20%, `planner` P0–P3 dependency selection & opportunistic P3, `skills` lifecycles).
3. Wire Theo v3 behind a clean opt-in mode (`AutopilotGoal::WinMission` flag or `THEO_V3=1` / `/autopilot` field) so we can A/B benchmark **Theo v2 vs. Theo v3** head-to-head on the exact same headless 60 Hz campaign suite (`01A`–`03C` and beyond!).
4. Delete legacy `autopilot/tactics.rs` only once Theo v3 strictly beats it across the campaign.
