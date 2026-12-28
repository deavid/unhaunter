# Inventory & Controls Architecture (Spec 10)

This document describes the finalized single-selection tool-belt, offline backpack, overflow-hand, lighting, tactile audio, and HUD feedback design implemented across `ungear-core`, `ungear-plugin`, `uninventory-plugin`, `ungearitems-logic`, `unclassic-mode-ui-plugin`, `uninput-plugin`, and `unlight-plugin`.

---

## 1. Single-Selection `PlayerGear` Model

Equipment is organized across four layers in `PlayerGear` (`crates/ungear-core/src/components/playergear.rs`):

1. **Tool Belt (`belt: [Option<Entity>; 4]`)** — 4 quick-access slots (`[1]`–`[4]`). Any item type may sit in any slot (no left/right type-locking). Clipped belt items remain powered if left `ON` (subject to the 1-Light Mutual Exclusion rule below).
2. **Single Active Selection (`active_slot: Option<ActiveHandSlot>`)** — Points to at most one item at a time:
   - `ActiveHandSlot::Belt(u8)` (`0..4`) — selects a clipped belt slot.
   - `ActiveHandSlot::Overflow(Entity)` — holds an unclipped floor item picked up while the belt is full.
   - **Mission-start default:** `hydrate_player_gear` packs starting loadout items via `add_gear_auto()`, which automatically selects `ActiveHandSlot::Belt(0)` on the first packed belt item.
3. **Offline Backpack (`backpack: Vec<Option<Entity>>`, default capacity `8`)** — Docked `2×4` reserve storage. Any item placed or swapped into the backpack is forced `OFF` (`Toggleable.is_on = false`, `FlashlightStatus::Off`, `UVTorch.enabled = false`, `RedTorch.enabled = false`, `Battery.drain_rate = 0.0`, `EquipmentPosition::Backpacked`) by both `force_item_inactive_in_backpack` and `enforce_backpacked_items_off` (`crates/ungear-plugin/src/net_state.rs`).
4. **Carried Prop (`held_item: Option<HeldObject>`)** — Separate slot for pickable map furniture/props.

### Read-Only Legacy Mirrors

For compatibility with sibling readers (`unagent-plugin`, HUD queries, mission telemetry), `PlayerGear::sync_legacy_mirrors()` maintains three derived read-only fields:
- `left_hand` = `None` (always `None` under single selection).
- `right_hand` = `resolved_active_hand()`.
- `inventory` = all remaining belt + backpack entities not equal to `resolved_active_hand()`.

`LocalPlayerPerception` (`crates/unagent-core/src/lib.rs`) mirrors this layout via `right_hand = resolved_active_hand()`, `left_hand = None`, `active_belt_slot = gear.active_belt_index().map(|i| i as u8)`, `belt`, `backpack`, and `overflow`.

### Retired Systems

- **`LookingGear` & `[Ctrl]: Peek`** — Retired (`looking_gear.rs` removed from `ungear-core` and `unclassic-mode-ui-plugin`). The single active item's status text and compact icon render directly in the single-icon under-character readout pill (`NearCharReadoutRoot` / `NearCharActiveIconBox`).
- **Dual-hand `SwapHands` (`[Tab]`/`swap_hand_equipment`)** — Retired; `[Tab]` now toggles the docked `2×4` Backpack overlay.

---

## 2. Unified Controls Table

| Input | Context | Behavior |
|---|---|---|
| `[1]`–`[4]` (tap) | Backpack closed | **Unselected occupied slot:** selects `Belt(slot)` without toggling `ON/OFF` (displaces any held `OVF` item to floor).<br>**Already-selected slot:** toggles item `ON/OFF` (or cycles `FlashlightStatus`).<br>**Empty slot:** triggers `EmptyShake` + `effects-chirp-click.ogg`. |
| `[1]`–`[4]` (tap) | Backpack open | If a bag slot is hovered or selected, starts a `1.1s` `RummageSwap` between that bag slot and `belt[slot]`. |
| `[1]`–`[4]` (hold ≥ `0.25s`, total `1.6s`) | Backpack closed | Starts `DeployBelt` channel (`1.6s`); releasing early cancels cleanly; completing deploys `belt[slot]` onto the floor as `DeployedGear`. |
| `[Q]` / Mouse Scroll (`MouseWheel`) | In-game (`Running`) | Cycles `active_slot` across occupied belt slots (`inventory_cycle` / `inventory_cycle_prev`), skipping empty slots. |
| Left-Click Belt Card / `OVF` Card | Backpack closed | Mirrors `[1]`–`[4]` tap/hold (`Select` on unselected, `Toggle` on selected, `1.6s` hold-drop to floor on belt or `OVF`). |
| `[R]` / Right-Click | In-game (not over HUD/overlay) | Toggles `ON/OFF` or triggers `resolved_active_hand()` (e.g. cycles `Flashlight`, activates `RepellentFlask`). |
| `[C]` | Active slot has `EvidenceSensor` | Toggles that sensor's `Evidence` mark in the Van `GhostGuess` journal (`untruckui-plugin/src/evidence.rs`). |
| `[G]` | In-game | Drops `held_item` (if carrying a prop) or `resolved_active_hand()` immediately onto the floor (`DeployedGear`). |
| `[F]` | In-game | Grabs nearest `FloorItemCollidable` within `1.0` tile: props go to `held_item`; gear goes to first free belt slot (selecting it if empty-handed), else `ActiveHandSlot::Overflow`. |
| `[Tab]` / HUD `BAG` Button | In-game | Toggles the docked `2×4` Backpack overlay; closing cancels any in-progress `RummageSwap`. |
| Left-Click `B1`–`B8` ↔ Belt / `OVF` | Backpack open | Click-to-swap (`1.1s` `RummageSwap` channel). Clicking an empty `B1`–`B8` slot with `OVF` held tucks `OVF` into that bag slot (`BackpackSwapTarget::Overflow`). |
| `[Esc]` / `[Shift]` (`ShiftLeft`/`ShiftRight`) | Backpack open or channel active | Snap-closes the Backpack overlay and cancels any active channel (`escape_consumed_frame` suppresses Pause on the same `[Esc]` frame). |
| `[Q]` | Pause menu (`InGameUiState::Pause`) | Exits the local player from the mission (`QuitMissionEvent`). |

---

## 3. Chest-Clipped Lights & 1-Light Mutual Exclusion

### Chest-Clipped Lights (`gather_flashlights_system`)

Any `LightEmitter` carried on `belt[0..4]` (whether currently selected in `active_slot` or unselected clipped to the chest) projects its beam along the player's full cursor aim `Direction` (`crates/unlight-plugin/src/maplight/systems/gathering.rs`). Players can therefore keep `Flashlight` clipped `ON` to their chest while actively holding and aiming a `Thermometer`, `EMFMeter`, `SpiritBox`, or `GeigerCounter`.

### 1-Light Mutual Exclusion (`enforce_single_active_light_on_body`)

Light emitters (`GearKind::is_light_emitter()`: `Flashlight`, `UVTorch`, `RedTorch`, `Videocam`) obey a strict **1 active carried light** rule (`crates/ungearitems-logic/src/systems/equipment.rs` and `handle_request_grab` in `crates/ungear-plugin/src/net_state.rs`):

- **Carried scope (`belt[0..4]` + `Overflow`):** Whenever a carried light emitter turns `ON` (or is grabbed while `ON`), every other carried light emitter on the player's belt/overflow is automatically switched `OFF` (with `PowerPulse { is_on: false }` feedback on its belt card).
- **World scope exemption:** `DeployedGear` lights left on the floor are **never** affected by mutual exclusion.
- **Non-light sensors unlimited:** Non-light tools (`Thermometer`, `EMFMeter`, `GeigerCounter`, `SpiritBox`, `Recorder`, etc.) are **never** affected and remain `ON` on the belt simultaneously in any combination.

---

## 4. Rummage Swap, `OVF` Hand Rules & Van Repellent Crafting

- **`1.1s` Rummage Swap (`RUMMAGE_CHANNEL_SECS = 1.1`):** Swapping between `backpack[bag_slot]` and `belt[belt_slot]` channels for `1.1s` while playing rummage audio (`RequestRummageAudio`). Completing the swap moves the belt item into the backpack (forced `OFF`), moves the bag item to the belt, and keeps `active_slot` pointing to `belt[belt_slot]` if that slot was active or the player was empty-handed.
- **`OVF` (Overflow Hand) Rules:**
  - Grabbing gear (`[F]`) when all 4 belt slots are full places the item into `ActiveHandSlot::Overflow(entity)`, rendered in a dedicated HUD `OVF` badge (`OverflowSlotRoot`).
  - Only **1** `OVF` item can be held at a time: selecting any belt slot (`[1]`–`[4]` / scroll / click) or grabbing another gear item while the belt is full automatically drops the previous `OVF` item to the floor (`DeployedGear`).
  - Hold-clicking `OVF` (`1.6s`) deploys it to the floor; `[G]` drops it immediately; clicking an empty backpack slot (or clicking `OVF` while the backpack is open) tucks `OVF` into the backpack via a `1.1s` `RummageSwap` (`BackpackSwapTarget::Overflow`).
- **Van Repellent Crafting Displacement (`place_crafted_repellent_in_gear`):**
  - If an existing `RepellentFlask` is already carried (belt, `OVF`, or backpack), it is replaced in-place (selecting it if on belt/`OVF`).
  - Else if a belt slot is free, the new `RepellentFlask` goes there and becomes `active_slot`.
  - Else (belt full), crafting **prefers displacing a non-light belt item** (active non-light slot first, else first non-light belt slot) rather than a `LightEmitter`, moving the displaced item into the first free backpack slot (forced `OFF`) or despawning it only if both belt and backpack are full.

---

## 5. Tactile Audio & HUD Micro-Animations

### Client-Local & Replicated Audio

- **Belt selection (`[1]`–`[4]` / scroll):** Plays `sounds/item-pickup-whoosh.ogg` (`0.42` volume) locally via `FlatAudio::play_ui`.
- **Empty belt slot tap:** Plays `sounds/effects-chirp-click.ogg` (`0.22` volume) locally via `FlatAudio::play_ui`.
- **Gear power toggle (`[R]` / Right-Click / re-tap):**
  - Triggering client plays `sounds/switch-on-1.ogg` or `sounds/switch-off-1.ogg` (`0.45` volume) at `0 ms` locally via `FlatAudio::play_ui`.
  - Authority broadcasts `ReplicatedSoundEvent` via `SendMode::BroadcastExcept(from_owner_id(gear_owner))` (`crates/ungearitems-plugin/src/net_state.rs`) so remote teammates hear spatialized clicks without double-playing on the triggering client.

### `BeltUiFeedbackState` Micro-Animations (`crates/ungear-core/src/resources/backpack.rs`)

- **`SelectPop` (`0.16s`):** Selected belt card overshoots vertically to `-9.0 px` and eases into its `-5.0 px` lifted rest offset (`vertical_offset_px`) while its icon swells `+5.0 px` (`icon_size_px`), paired with an amber/gold border flash and `pill_pulse` on `NearCharActiveIconBox`.
- **`PowerPulse { is_on }` (`0.16s`):** Belt card performs a `2.5 px` tactile dip (`BELT_POWER_DIP_SECS = 0.045s`) and rebounds, flashing emerald (`is_on: true`) or muted amber (`is_on: false`) on both the slot card and (when active) `NearCharActiveIconBox`. Unselected `ON` belt slots display an emerald `BeltSlotOnDot` and emerald border glow.
- **`EmptyShake` (`0.13s`):** Tapping an empty belt slot triggers a damped `±3.0 px` horizontal oscillation (`horizontal_offset_px`) with a dim red-brown border flash.
