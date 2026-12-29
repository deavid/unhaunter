use crate::autopilot::AutopilotState;
use crate::autopilot::memory::{parse_emf_level, parse_temperature_c};
use crate::http_bridge::AgentCommandQueues;
use crate::perception::classify_behavior_kind;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::HashMap;
use unagent_core::{
    AutopilotGoal, TimelineCategory, TimelineEntry, TimelineEvent, TimelineResponse,
};
use unbehavior_core::behavior::{Behavior, Interactive};
use unbehavior_core::components::{Door, Light};
use unbehavior_core::state::TileState;
use unboard_core::resources::{
    board_topology::BoardTopology, roomdb::RoomTopology, visibility_data::VisibilityData,
};
use uncommon_states_core::UIContextState;
use ungear_core::components::{
    core::{Electronic, ItemName, StatusText},
    playergear::PlayerGear,
};
use ungear_core::types::gear::kind::GearKind;
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use unmission_core::types::SimulationState;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSprite};
use unreplicon_core::components::MissionGoalEntity;
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;
use unwalkie_core::resources::{WalkiePlay, WalkieSoundState};

const MAX_TIMELINE_ENTRIES: usize = 500;
const SFX_COALESCE_WINDOW_SECS: f32 = 3.0;

/// Bounded, priority-evicting flight recorder of mission events for a single client.
#[derive(Resource)]
pub(crate) struct MissionTimeline {
    next_seq: u64,
    mission_start_app_secs: f64,
    last_mission_secs: f32,
    entries: Vec<TimelineEntry>,
}

impl Default for MissionTimeline {
    fn default() -> Self {
        Self {
            next_seq: 1,
            mission_start_app_secs: 0.0,
            last_mission_secs: 0.0,
            entries: Vec::new(),
        }
    }
}

impl MissionTimeline {
    /// Reset entries and mission clock anchor while keeping `next_seq` monotonic.
    pub(crate) fn reset(&mut self, app_secs: f64) {
        self.entries.clear();
        self.mission_start_app_secs = app_secs;
        self.last_mission_secs = 0.0;
    }

    /// Push a new timeline entry, evicting oldest `Sfx` first, then non-`Walkie`, then `Walkie`.
    pub(crate) fn push(&mut self, app_secs: f64, category: TimelineCategory, event: TimelineEvent) {
        let mission_secs = (app_secs - self.mission_start_app_secs).max(0.0) as f32;
        self.last_mission_secs = self.last_mission_secs.max(mission_secs);

        while self.entries.len() >= MAX_TIMELINE_ENTRIES {
            let evict_idx = self
                .entries
                .iter()
                .position(|e| e.category == TimelineCategory::Sfx)
                .or_else(|| {
                    self.entries
                        .iter()
                        .position(|e| e.category != TimelineCategory::Walkie)
                })
                .unwrap_or(0);
            self.entries.remove(evict_idx);
        }

        let seq = self.next_seq;
        self.next_seq += 1;
        self.entries.push(TimelineEntry {
            seq,
            app_secs,
            mission_secs,
            category,
            event,
        });
    }

    /// Coalesce repeated sound effects within `SFX_COALESCE_WINDOW_SECS` into a single `SfxBurst`.
    pub(crate) fn push_sfx(&mut self, app_secs: f64, source: &str, sound_file: &str, volume: f32) {
        let mission_secs = (app_secs - self.mission_start_app_secs).max(0.0) as f32;
        self.last_mission_secs = self.last_mission_secs.max(mission_secs);

        for entry in self.entries.iter_mut().rev() {
            if let TimelineEvent::SfxBurst {
                source: ref s,
                sound_file: ref sf,
                ref mut count,
                ref mut last_mission_secs,
                ref mut max_volume,
                ..
            } = entry.event
                && s == source
                && sf == sound_file
                && (mission_secs - *last_mission_secs) <= SFX_COALESCE_WINDOW_SECS
            {
                *count += 1;
                *last_mission_secs = mission_secs;
                *max_volume = max_volume.max(volume);
                return;
            }
        }

        self.push(
            app_secs,
            TimelineCategory::Sfx,
            TimelineEvent::SfxBurst {
                source: source.to_string(),
                sound_file: sound_file.to_string(),
                count: 1,
                first_mission_secs: mission_secs,
                last_mission_secs: mission_secs,
                max_volume: volume,
            },
        );
    }

    /// Return all retained entries strictly newer than `since_seq`.
    pub(crate) fn since(&self, since_seq: u64) -> TimelineResponse {
        let entries = self
            .entries
            .iter()
            .filter(|e| e.seq > since_seq)
            .cloned()
            .collect();
        TimelineResponse {
            next_seq: self.next_seq,
            total_entries: self.entries.len(),
            mission_secs: self.last_mission_secs,
            entries,
        }
    }
}

#[derive(Default)]
struct ActiveWalkie {
    event_name: String,
    subtitle: String,
    ogg_path: String,
    started_at: f32,
    was_outro: bool,
    saw_talking: bool,
    saw_urgent: bool,
}

type InventorySnapshot = (Option<String>, Option<String>, Vec<String>);
type JournalSnapshot = (Option<String>, Vec<String>, Vec<String>, usize);

/// Edge-detection state for `record_timeline_events`.
#[derive(Resource, Default)]
pub(crate) struct TimelineTracker {
    active_walkie: Option<ActiveWalkie>,
    in_truck: bool,
    hiding: bool,
    room: Option<String>,
    room_entered_at: f32,
    last_inventory: InventorySnapshot,
    gear_on: [Option<(String, bool)>; 2],
    gear_glitch: HashMap<u64, bool>,
    last_health: Option<f32>,
    sanity_crossed_50: bool,
    sanity_crossed_25: bool,
    asphyxia_active: bool,
    temp_thresholds_crossed: HashMap<String, Vec<i32>>,
    room_max_emf: HashMap<String, f32>,
    repellent_crafted: Option<u32>,
    autopilot_phase: Option<String>,
    last_journal: Option<JournalSnapshot>,
    world_entity_states: HashMap<u64, String>,
}

pub(crate) fn reset_timeline_on_enter_ingame(
    time: Res<Time<Virtual>>,
    mut timeline: ResMut<MissionTimeline>,
    mut tracker: ResMut<TimelineTracker>,
) {
    timeline.reset(time.elapsed_secs_f64());
    *tracker = TimelineTracker::default();
}

pub(crate) fn handle_timeline_requests(
    mut queues: ResMut<AgentCommandQueues>,
    timeline: Res<MissionTimeline>,
) {
    while let Some((since_seq, reply)) = queues.timeline_get.pop_front() {
        let _ = reply.send(timeline.since(since_seq));
    }
}

type LocalTimelinePlayer<'w, 's> = Query<
    'w,
    's,
    (
        &'static Position,
        Option<&'static PlayerGear>,
        Option<&'static PlayerVitals>,
        Option<&'static VisibilityData>,
        Option<&'static InTruck>,
        Option<&'static Hiding>,
    ),
    (With<PlayerSprite>, With<MainPlayer>),
>;

type TimelineGearQuery<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static GearKind>,
        Option<&'static ItemName>,
        Option<&'static Toggleable>,
        Option<&'static StatusText>,
        Option<&'static Electronic>,
    ),
>;

type WorldChangeFilter = Or<(Changed<Behavior>, Changed<Toggleable>)>;
type InteractiveWorldFilter = Or<(With<Interactive>, With<Door>, With<Light>)>;

type ChangedWorldQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Position,
        &'static Behavior,
        Option<&'static Toggleable>,
    ),
    (
        InteractiveWorldFilter,
        WorldChangeFilter,
        Without<PlayerSprite>,
    ),
>;

#[derive(SystemParam)]
pub(crate) struct TimelineParams<'w, 's> {
    virtual_time: Res<'w, Time<Virtual>>,
    ui_context: Res<'w, State<UIContextState>>,
    sim_state: Res<'w, State<SimulationState>>,
    in_game_ui: Option<Res<'w, State<InGameUiState>>>,
    walkie_play: Option<Res<'w, WalkiePlay>>,
    room_topology: Option<Res<'w, RoomTopology>>,
    board_topology: Option<Res<'w, BoardTopology>>,
    autopilot: Option<Res<'w, AutopilotState>>,
    q_player: LocalTimelinePlayer<'w, 's>,
    q_gear: TimelineGearQuery<'w, 's>,
    q_ghost_guess:
        Query<'w, 's, &'static GhostGuess, (With<MissionGoalEntity>, Changed<GhostGuess>)>,
    q_craft_tracker: Query<'w, 's, &'static RepellentCraftTracker, With<MissionGoalEntity>>,
    q_changed_world: ChangedWorldQuery<'w, 's>,
    q_added_behavior: Query<'w, 's, (), Added<Behavior>>,
}

fn gear_label(gk: Option<&GearKind>, name: Option<&ItemName>) -> String {
    if let Some(n) = name
        && !n.0.is_empty()
    {
        return n.0.clone();
    }
    gk.map(|k| format!("{:?}", k))
        .unwrap_or_else(|| "None".to_string())
}

pub(crate) fn record_timeline_events(
    p: TimelineParams,
    mut timeline: ResMut<MissionTimeline>,
    mut tracker: ResMut<TimelineTracker>,
) {
    if *p.ui_context.get() != UIContextState::InGame {
        return;
    }

    let app_secs = p.virtual_time.elapsed_secs_f64();
    let mission_secs = (app_secs - timeline.mission_start_app_secs).max(0.0) as f32;
    timeline.last_mission_secs = timeline.last_mission_secs.max(mission_secs);

    // 1. Walkie lifecycle.
    track_walkie(
        &p.walkie_play,
        app_secs,
        mission_secs,
        &mut timeline,
        &mut tracker,
    );

    // 2. Autopilot phase changes.
    if let Some(ap) = p.autopilot.as_ref()
        && (ap.goal != AutopilotGoal::Idle || tracker.autopilot_phase.is_some())
        && tracker.autopilot_phase.as_deref() != Some(ap.phase.as_str())
    {
        tracker.autopilot_phase = Some(ap.phase.clone());
        timeline.push(
            app_secs,
            TimelineCategory::Autopilot,
            TimelineEvent::AutopilotPhaseChanged {
                phase: ap.phase.clone(),
                note: ap.last_note.clone(),
            },
        );
    }

    // 3. Journal & RepellentCraftTracker on MissionGoalEntity.
    if let Some(guess) = p.q_ghost_guess.iter().next() {
        let ghost_type = guess.ghost_type.map(|g| g.name().to_string());
        let mut evidences_found: Vec<String> = guess
            .evidences_found
            .iter()
            .map(|e| e.name().to_string())
            .collect();
        evidences_found.sort();
        let mut evidences_missing: Vec<String> = guess
            .evidences_missing
            .iter()
            .map(|e| e.name().to_string())
            .collect();
        evidences_missing.sort();
        let discarded = guess.ghosts_discarded.len();

        let is_empty_default = ghost_type.is_none()
            && evidences_found.is_empty()
            && evidences_missing.is_empty()
            && discarded == 0;
        let snap = (
            ghost_type.clone(),
            evidences_found.clone(),
            evidences_missing.clone(),
            discarded,
        );
        if !(is_empty_default && tracker.last_journal.is_none())
            && tracker.last_journal.as_ref() != Some(&snap)
        {
            tracker.last_journal = Some(snap);
            timeline.push(
                app_secs,
                TimelineCategory::Ui,
                TimelineEvent::JournalChanged {
                    ghost_type,
                    evidences_found,
                    evidences_missing,
                    ghosts_discarded_count: discarded,
                },
            );
        }
    }

    if let Some(ct) = p.q_craft_tracker.iter().next() {
        let prev = tracker.repellent_crafted.unwrap_or(0);
        if ct.crafted_count > prev {
            timeline.push(
                app_secs,
                TimelineCategory::World,
                TimelineEvent::RepellentCrafted {
                    crafted_count: ct.crafted_count,
                    max_crafts: ct.max_crafts,
                },
            );
        }
        tracker.repellent_crafted = Some(ct.crafted_count);
    }

    if *p.sim_state.get() != SimulationState::Ready {
        return;
    }

    // 4. Local player body, truck, hiding, room, gear, sensors, vitals.
    let Some((pos, gear, vitals, vis_data, in_truck, hiding)) = p.q_player.iter().next() else {
        return;
    };

    let in_truck_now = in_truck.is_some()
        || p.in_game_ui
            .as_ref()
            .is_some_and(|s| ***s == InGameUiState::Truck);
    if in_truck_now != tracker.in_truck {
        tracker.in_truck = in_truck_now;
        timeline.push(
            app_secs,
            TimelineCategory::Navigation,
            if in_truck_now {
                TimelineEvent::TruckEntered
            } else {
                TimelineEvent::TruckExited
            },
        );
    }

    let hiding_now = hiding.is_some();
    if hiding_now != tracker.hiding {
        tracker.hiding = hiding_now;
        timeline.push(
            app_secs,
            TimelineCategory::Survival,
            if hiding_now {
                TimelineEvent::HidingEntered
            } else {
                TimelineEvent::HidingExited
            },
        );
    }

    let bpos = pos.to_board_position();
    let current_room = if in_truck_now {
        None
    } else {
        p.room_topology
            .as_ref()
            .and_then(|rt| rt.room_tiles.get(&bpos).cloned())
    };
    if current_room != tracker.room {
        let prev_dwell_secs = (mission_secs - tracker.room_entered_at).max(0.0);
        let from = tracker.room.take();
        tracker.room = current_room.clone();
        tracker.room_entered_at = mission_secs;
        timeline.push(
            app_secs,
            TimelineCategory::Navigation,
            TimelineEvent::RoomChanged {
                from,
                to: current_room.clone(),
                prev_dwell_secs,
            },
        );
    }

    // Inventory, gear toggle, glitch, and held-sensor readings.
    let mut temp_c: Option<f32> = None;
    let mut emf_level: Option<f32> = None;
    if let Some(gear) = gear {
        let read_name = |ent: Entity| -> Option<String> {
            let (gk, name, _, _, _) = p.q_gear.get(ent).ok()?;
            Some(gear_label(gk, name))
        };
        let left_name = gear.left_hand.and_then(read_name);
        let right_name = gear.right_hand.and_then(read_name);
        let inv_names: Vec<String> = gear
            .inventory
            .iter()
            .filter_map(|&e| read_name(e))
            .collect();
        let inv_snap = (left_name, right_name, inv_names);

        if inv_snap != tracker.last_inventory {
            tracker.last_inventory = inv_snap.clone();
            timeline.push(
                app_secs,
                TimelineCategory::Gear,
                TimelineEvent::InventoryChanged {
                    left_hand: inv_snap.0,
                    right_hand: inv_snap.1,
                    inventory: inv_snap.2,
                },
            );
        }

        for (idx, slot_name, slot_ent) in [
            (0usize, "left_hand", gear.left_hand),
            (1usize, "right_hand", gear.right_hand),
        ] {
            if let Some(ent) = slot_ent
                && let Ok((gk, name, Some(tog), _, _)) = p.q_gear.get(ent)
            {
                let g_name = gear_label(gk, name);
                if let Some((prev_name, prev_on)) = &tracker.gear_on[idx]
                    && prev_name == &g_name
                    && *prev_on != tog.is_on
                {
                    timeline.push(
                        app_secs,
                        TimelineCategory::Gear,
                        TimelineEvent::GearToggled {
                            slot: slot_name.to_string(),
                            gear: g_name.clone(),
                            is_on: tog.is_on,
                        },
                    );
                }
                tracker.gear_on[idx] = Some((g_name, tog.is_on));
            } else {
                tracker.gear_on[idx] = None;
            }
        }

        let mut active_gear_bits = Vec::new();
        for ent in [gear.left_hand, gear.right_hand]
            .into_iter()
            .flatten()
            .chain(gear.inventory.iter().copied())
        {
            if let Ok((gk, name, _, status_text, elec)) = p.q_gear.get(ent) {
                if let Some(elec) = elec {
                    let bits = ent.to_bits();
                    active_gear_bits.push(bits);
                    let active = elec.glitch_timer > 0.0 || elec.glitch_intensity > 0.1;
                    let prev = tracker.gear_glitch.get(&bits).copied().unwrap_or(false);
                    if active != prev {
                        tracker.gear_glitch.insert(bits, active);
                        timeline.push(
                            app_secs,
                            TimelineCategory::Sensor,
                            TimelineEvent::ElectronicGlitchChanged {
                                active,
                                gear: gear_label(gk, name),
                            },
                        );
                    }
                }
                if (gear.left_hand == Some(ent) || gear.right_hand == Some(ent))
                    && let Some(st) = status_text
                {
                    if temp_c.is_none() {
                        temp_c = parse_temperature_c(&st.0);
                    }
                    if emf_level.is_none() {
                        emf_level = parse_emf_level(&st.0);
                    }
                }
            }
        }
        tracker
            .gear_glitch
            .retain(|b, _| active_gear_bits.contains(b));
    }

    if !in_truck_now {
        let room_key = current_room
            .clone()
            .unwrap_or_else(|| "<outside>".to_string());
        if let Some(tc) = temp_c.filter(|t| t.is_finite()) {
            let crossed = tracker
                .temp_thresholds_crossed
                .entry(room_key.clone())
                .or_default();
            for thresh in [10i32, 5, 0] {
                let thresh_f = thresh as f32;
                if !crossed.contains(&thresh) {
                    if tc < thresh_f {
                        crossed.push(thresh);
                        timeline.push(
                            app_secs,
                            TimelineCategory::Sensor,
                            TimelineEvent::TemperatureThreshold {
                                room: current_room.clone(),
                                threshold_c: thresh_f,
                                temp_c: tc,
                            },
                        );
                    }
                } else if tc > thresh_f + 0.5 {
                    crossed.retain(|&v| v != thresh);
                }
            }
        }

        if let Some(emf) = emf_level.filter(|e| e.is_finite()) {
            let prev_peak = tracker.room_max_emf.get(&room_key).copied().unwrap_or(0.0);
            if emf >= 2.0 && (prev_peak < 2.0 || emf >= prev_peak + 0.5) {
                tracker.room_max_emf.insert(room_key, emf);
                timeline.push(
                    app_secs,
                    TimelineCategory::Sensor,
                    TimelineEvent::RoomEmfPeak {
                        room: current_room.clone(),
                        emf_level: emf,
                    },
                );
            }
        }
    }

    // Vitals: health damage, sanity milestones, asphyxia.
    if let Some(v) = vitals {
        match tracker.last_health {
            Some(prev_h) => {
                let delta = v.health - prev_h;
                if delta <= -1.0 {
                    tracker.last_health = Some(v.health);
                    timeline.push(
                        app_secs,
                        TimelineCategory::Survival,
                        TimelineEvent::HealthDamaged {
                            delta,
                            health_after: v.health,
                        },
                    );
                } else if v.health > prev_h {
                    tracker.last_health = Some(v.health);
                }
            }
            None => tracker.last_health = Some(v.health),
        }

        if !tracker.sanity_crossed_50 && v.sanity < 50.0 {
            tracker.sanity_crossed_50 = true;
            timeline.push(
                app_secs,
                TimelineCategory::Survival,
                TimelineEvent::SanityMilestone {
                    threshold_pct: 50.0,
                    sanity: v.sanity,
                },
            );
        } else if tracker.sanity_crossed_50 && v.sanity >= 55.0 {
            tracker.sanity_crossed_50 = false;
        }

        if !tracker.sanity_crossed_25 && v.sanity < 25.0 {
            tracker.sanity_crossed_25 = true;
            timeline.push(
                app_secs,
                TimelineCategory::Survival,
                TimelineEvent::SanityMilestone {
                    threshold_pct: 25.0,
                    sanity: v.sanity,
                },
            );
        } else if tracker.sanity_crossed_25 && v.sanity >= 30.0 {
            tracker.sanity_crossed_25 = false;
        }

        if !tracker.asphyxia_active && v.asphyxia_acute >= 10.0 {
            tracker.asphyxia_active = true;
            timeline.push(
                app_secs,
                TimelineCategory::Survival,
                TimelineEvent::AsphyxiaChanged {
                    active: true,
                    acute: v.asphyxia_acute,
                },
            );
        } else if tracker.asphyxia_active && v.asphyxia_acute <= 3.0 {
            tracker.asphyxia_active = false;
            timeline.push(
                app_secs,
                TimelineCategory::Survival,
                TimelineEvent::AsphyxiaChanged {
                    active: false,
                    acute: v.asphyxia_acute,
                },
            );
        }
    }

    // 5. Visible world entity state transitions (doors, lights, switches, etc.).
    if let (Some(vis_data), Some(board)) = (vis_data, p.board_topology.as_ref()) {
        for (entity, e_pos, behavior, toggleable) in p.q_changed_world.iter() {
            let e_bpos = e_pos.to_board_position();
            let vis = e_bpos
                .ndidx_checked(board.map_size)
                .and_then(|idx| vis_data.visibility_field.get(idx).copied())
                .unwrap_or(0.0);
            if vis <= 0.0 {
                continue;
            }

            let state = if behavior.p.is_door {
                if matches!(behavior.state(), TileState::Open) {
                    "open".to_string()
                } else {
                    "closed".to_string()
                }
            } else if let Some(on) =
                toggleable
                    .map(|t| t.is_on)
                    .or_else(|| match behavior.state() {
                        TileState::On => Some(true),
                        TileState::Off => Some(false),
                        _ => None,
                    })
            {
                if on {
                    "on".to_string()
                } else {
                    "off".to_string()
                }
            } else {
                format!("{:?}", behavior.state()).to_ascii_lowercase()
            };

            let bits = entity.to_bits();
            if p.q_added_behavior.contains(entity) {
                tracker.world_entity_states.insert(bits, state);
                continue;
            }

            if tracker.world_entity_states.get(&bits).map(String::as_str) == Some(state.as_str()) {
                continue;
            }
            tracker.world_entity_states.insert(bits, state.clone());

            let kind = classify_behavior_kind(behavior);
            let label = if !behavior.p.object.name.is_empty() {
                behavior.p.object.name.clone()
            } else {
                behavior.key_cvo().to_key_string()
            };

            timeline.push(
                app_secs,
                TimelineCategory::World,
                TimelineEvent::WorldInteraction {
                    entity_bits: bits,
                    kind,
                    label,
                    state,
                },
            );
        }
    }
}

fn track_walkie(
    walkie_play: &Option<Res<WalkiePlay>>,
    app_secs: f64,
    mission_secs: f32,
    timeline: &mut MissionTimeline,
    tracker: &mut TimelineTracker,
) {
    let Some(wp) = walkie_play.as_ref() else {
        return;
    };

    let is_outro = matches!(wp.state, Some(WalkieSoundState::Outro));
    let is_talking = matches!(wp.state, Some(WalkieSoundState::Talking));
    let is_urgent = wp.urgent_pending;

    match (&wp.event, &wp.current_voice_line) {
        (Some(ev), Some(vl)) => {
            let ev_name = format!("{:?}", ev);
            if let Some(ref mut prev) = tracker.active_walkie {
                if prev.ogg_path == vl.ogg_path && prev.event_name == ev_name {
                    prev.was_outro |= is_outro;
                    prev.saw_talking |= is_talking;
                    prev.saw_urgent |= is_urgent;
                    return;
                }

                let prev_ended = prev.clone_finished(mission_secs);
                if prev.was_outro {
                    timeline.push(
                        app_secs,
                        TimelineCategory::Walkie,
                        TimelineEvent::WalkieEnded {
                            event: prev_ended.0,
                            subtitle: prev_ended.1,
                            duration_secs: prev_ended.2,
                        },
                    );
                } else {
                    timeline.push(
                        app_secs,
                        TimelineCategory::Walkie,
                        TimelineEvent::WalkieInterrupted {
                            event: prev_ended.0,
                            subtitle: prev_ended.1,
                            reason: if prev.saw_urgent {
                                "urgent_override".to_string()
                            } else {
                                "replaced".to_string()
                            },
                        },
                    );
                }
                tracker.active_walkie = None;
            }

            timeline.push(
                app_secs,
                TimelineCategory::Walkie,
                TimelineEvent::WalkieStarted {
                    event: ev_name.clone(),
                    subtitle: vl.subtitle_text.clone(),
                    ogg_path: vl.ogg_path.clone(),
                },
            );
            if ev_name.contains("Hunt") {
                timeline.push(
                    app_secs,
                    TimelineCategory::Survival,
                    TimelineEvent::HuntWarning {
                        detail: format!("{}: {}", ev_name, vl.subtitle_text),
                    },
                );
            }
            tracker.active_walkie = Some(ActiveWalkie {
                event_name: ev_name,
                subtitle: vl.subtitle_text.clone(),
                ogg_path: vl.ogg_path.clone(),
                started_at: mission_secs,
                was_outro: is_outro,
                saw_talking: is_talking,
                saw_urgent: is_urgent,
            });
        }
        (None, _) => {
            if let Some(prev) = tracker.active_walkie.take() {
                let duration_secs = (mission_secs - prev.started_at).max(0.0);
                if prev.was_outro || is_outro {
                    timeline.push(
                        app_secs,
                        TimelineCategory::Walkie,
                        TimelineEvent::WalkieEnded {
                            event: prev.event_name,
                            subtitle: prev.subtitle,
                            duration_secs,
                        },
                    );
                } else {
                    timeline.push(
                        app_secs,
                        TimelineCategory::Walkie,
                        TimelineEvent::WalkieInterrupted {
                            event: prev.event_name,
                            subtitle: prev.subtitle,
                            reason: if prev.saw_talking {
                                "cleared_before_outro".to_string()
                            } else {
                                "cleared_early".to_string()
                            },
                        },
                    );
                }
            }
        }
        (Some(_), None) => {
            if let Some(ref mut prev) = tracker.active_walkie {
                prev.was_outro |= is_outro;
                prev.saw_talking |= is_talking;
                prev.saw_urgent |= is_urgent;
            }
        }
    }
}

impl ActiveWalkie {
    fn clone_finished(&self, mission_secs: f32) -> (String, String, f32) {
        (
            self.event_name.clone(),
            self.subtitle.clone(),
            (mission_secs - self.started_at).max(0.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sfx_coalescing_within_window() {
        let mut tl = MissionTimeline::default();
        tl.reset(10.0);

        tl.push_sfx(11.0, "sound", "sounds/step.ogg", 0.4);
        tl.push_sfx(12.2, "sound", "sounds/step.ogg", 0.7);
        tl.push_sfx(13.5, "sound", "sounds/step.ogg", 0.5);
        // Outside 3.0s window from last_mission_secs (3.5): starts a second burst.
        tl.push_sfx(17.0, "sound", "sounds/step.ogg", 0.9);

        let resp = tl.since(0);
        assert_eq!(resp.entries.len(), 2);
        match &resp.entries[0].event {
            TimelineEvent::SfxBurst {
                count,
                first_mission_secs,
                last_mission_secs,
                max_volume,
                ..
            } => {
                assert_eq!(*count, 3);
                assert!((*first_mission_secs - 1.0).abs() < 1e-4);
                assert!((*last_mission_secs - 3.5).abs() < 1e-4);
                assert!((*max_volume - 0.7).abs() < 1e-4);
            }
            other => panic!("expected SfxBurst, got {:?}", other),
        }
        match &resp.entries[1].event {
            TimelineEvent::SfxBurst { count, .. } => assert_eq!(*count, 1),
            other => panic!("expected SfxBurst, got {:?}", other),
        }
    }

    #[test]
    fn protected_walkie_not_evicted_by_sfx_spam() {
        let mut tl = MissionTimeline::default();
        tl.reset(0.0);

        tl.push(
            1.0,
            TimelineCategory::Walkie,
            TimelineEvent::WalkieStarted {
                event: "ChapterIntro".to_string(),
                subtitle: "Welcome".to_string(),
                ogg_path: "walkie/intro.ogg".to_string(),
            },
        );
        for i in 0..600 {
            tl.push_sfx(
                10.0 + (i as f64) * 5.0,
                "sound",
                &format!("sounds/sfx_{}.ogg", i),
                0.5,
            );
        }

        let resp = tl.since(0);
        assert_eq!(resp.total_entries, MAX_TIMELINE_ENTRIES);
        assert!(matches!(
            resp.entries[0].event,
            TimelineEvent::WalkieStarted { .. }
        ));
    }

    #[test]
    fn since_seq_filters_entries() {
        let mut tl = MissionTimeline::default();
        tl.reset(5.0);
        tl.push(
            6.0,
            TimelineCategory::Navigation,
            TimelineEvent::TruckEntered,
        );
        tl.push(
            7.0,
            TimelineCategory::Navigation,
            TimelineEvent::TruckExited,
        );
        tl.push(
            8.0,
            TimelineCategory::Survival,
            TimelineEvent::HidingEntered,
        );

        let all = tl.since(0);
        assert_eq!(all.entries.len(), 3);
        assert_eq!(all.next_seq, 4);

        let tail = tl.since(2);
        assert_eq!(tail.entries.len(), 1);
        assert_eq!(tail.entries[0].seq, 3);
        assert!(matches!(
            tail.entries[0].event,
            TimelineEvent::HidingEntered
        ));
    }
}
