use crate::http_bridge::AgentCommandQueues;
use crate::timeline::MissionTimeline;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::collections::VecDeque;
use unagent_core::{
    GearPerception, HeardAudioEvent, LocalPlayerPerception, PlayerPerception, SummaryPerception,
    UiButtonInfo, VisibleEntityInfo, VitalsPerception,
};
use unaudiospatial_core::components::FlatAudio;
use unaudiospatial_core::events::{LocalSoundEvent, SoundEvent};
use unbehavior_core::behavior::{Behavior, Interactive};
use unbehavior_core::components::{Door, Light};
use unbehavior_core::state::TileState;
use unboard_core::resources::{
    board_topology::BoardTopology, roomdb::RoomTopology, visibility_data::VisibilityData,
};
use unfog_core::components::VisibleMiasmaHazard;
use uncommon_states_core::{BootState, UIContextState};
use ungear_core::components::{
    core::{Battery, Electronic, ItemName, StatusText},
    playergear::PlayerGear,
};
use ungear_core::resources::backpack::BackpackUiState;
use ungear_core::types::gear::kind::GearKind;
use uninput_core::states::InGameUiState;
use uninteraction_core::interaction::Toggleable;
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::spectral::{SpectralInfluence, SpectralInfluenceType};
use unmenu_core::components::{MenuItemDisabled, MenuItemInteractive};
use unmission_core::types::SimulationState;
use unnavigation_core::components::waypoint::WaypointQueue;
use unplayer_core::components::{Hiding, MainPlayer, PlayerSpectating, PlayerSprite};
use unreplicon_core::messages::ReplicatedSoundEvent;
use unspatial_core::{direction::Direction, position::Position};
use untruck_core::components::{
    in_truck::InTruck, truck_tab::TruckTab, truck_ui_button::TruckUIButton,
    truck_ui_markers::VanLoadoutButton,
};
use untruck_core::types::{
    tab::{TabContents, TabState},
    truck_button::TruckButtonState,
};
use unvitals_core::components::{PlayerVitals, Stamina};
use unwalkie_core::{
    events::{hint::OnScreenHintEvent, walkie_types::WalkieTalkingEvent},
    resources::WalkiePlay,
};

const MAX_RECENT_AUDIO_EVENTS: usize = 50;

#[derive(Resource, Default)]
pub(crate) struct RecentAudioLog {
    pub(crate) entries: VecDeque<HeardAudioEvent>,
}

impl RecentAudioLog {
    fn push_capped(&mut self, event: HeardAudioEvent) {
        self.entries.push_back(event);
        while self.entries.len() > MAX_RECENT_AUDIO_EVENTS {
            self.entries.pop_front();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_audio_events(
    time: Res<Time<Real>>,
    virtual_time: Res<Time<Virtual>>,
    ui_context: Res<State<UIContextState>>,
    mut log: ResMut<RecentAudioLog>,
    mut timeline: ResMut<MissionTimeline>,
    mut walkie_ev: MessageReader<WalkieTalkingEvent>,
    mut hint_ev: MessageReader<OnScreenHintEvent>,
    mut sound_ev: MessageReader<SoundEvent>,
    mut local_sound_ev: MessageReader<LocalSoundEvent>,
    mut replicated_sound_ev: MessageReader<ReplicatedSoundEvent>,
    q_flat_audio: Query<&FlatAudio, Added<FlatAudio>>,
) {
    let ts = time.elapsed_secs_f64();
    let v_ts = virtual_time.elapsed_secs_f64();
    let in_game = *ui_context.get() == UIContextState::InGame;

    for ev in walkie_ev.read() {
        log.push_capped(HeardAudioEvent {
            timestamp_secs: ts,
            source: "walkie".to_string(),
            detail: format!("{:?}", ev.event),
            volume: None,
        });
    }

    for ev in hint_ev.read() {
        log.push_capped(HeardAudioEvent {
            timestamp_secs: ts,
            source: "hint".to_string(),
            detail: ev.hint_text.clone(),
            volume: None,
        });
    }

    for ev in sound_ev.read() {
        log.push_capped(HeardAudioEvent {
            timestamp_secs: ts,
            source: "sound".to_string(),
            detail: ev.sound_file.clone(),
            volume: Some(ev.volume),
        });
        if in_game {
            timeline.push_sfx(v_ts, "sound", &ev.sound_file, ev.volume);
        }
    }

    for ev in local_sound_ev.read() {
        log.push_capped(HeardAudioEvent {
            timestamp_secs: ts,
            source: "local_sound".to_string(),
            detail: ev.sound_file.clone(),
            volume: Some(ev.volume),
        });
        if in_game {
            timeline.push_sfx(v_ts, "local_sound", &ev.sound_file, ev.volume);
        }
    }

    for ev in replicated_sound_ev.read() {
        log.push_capped(HeardAudioEvent {
            timestamp_secs: ts,
            source: "replicated_sound".to_string(),
            detail: ev.sound_file.clone(),
            volume: Some(ev.volume),
        });
        if in_game {
            timeline.push_sfx(v_ts, "replicated_sound", &ev.sound_file, ev.volume);
        }
    }

    for flat in q_flat_audio.iter() {
        log.push_capped(HeardAudioEvent {
            timestamp_secs: ts,
            source: "flat_audio".to_string(),
            detail: flat.sound_file.clone(),
            volume: Some(flat.volume_multiplier),
        });
        if in_game {
            timeline.push_sfx(v_ts, "flat_audio", &flat.sound_file, flat.volume_multiplier);
        }
    }
}

type UiButtonQueryItem<'a> = (
    Entity,
    &'a Interaction,
    Option<&'a MenuItemInteractive>,
    Option<&'a MenuItemDisabled>,
    Option<&'a TruckUIButton>,
    Option<&'a TruckTab>,
    Option<&'a VanLoadoutButton>,
    Option<&'a Children>,
    Option<&'a InheritedVisibility>,
    Option<&'a Button>,
);

type UiButtonFilter = Or<(With<Button>, With<TruckTab>, With<MenuItemInteractive>)>;

type LocalPlayerQueryItem<'a> = (
    Entity,
    &'a Position,
    &'a Direction,
    Option<&'a PlayerVitals>,
    Option<&'a Stamina>,
    Option<&'a PlayerGear>,
    Option<&'a VisibilityData>,
    Option<&'a InTruck>,
    Option<&'a Hiding>,
    Option<&'a PlayerSpectating>,
    Option<&'a WaypointQueue>,
);

type InteractiveWorldFilter = Or<(With<Interactive>, With<Door>, With<Light>)>;

#[derive(SystemParam)]
pub(crate) struct PerceptionParams<'w, 's> {
    ui_context: Res<'w, State<UIContextState>>,
    in_game_ui: Option<Res<'w, State<InGameUiState>>>,
    sim_state: Res<'w, State<SimulationState>>,
    boot_state: Res<'w, State<BootState>>,
    virtual_time: Res<'w, Time<Virtual>>,
    real_time: Res<'w, Time<Real>>,
    audio_log: Res<'w, RecentAudioLog>,
    walkie_play: Option<Res<'w, WalkiePlay>>,
    room_topology: Option<Res<'w, RoomTopology>>,
    board_topology: Option<Res<'w, BoardTopology>>,
    light_grid: Option<Res<'w, LightGrid>>,
    backpack_ui: Option<Res<'w, BackpackUiState>>,
    q_buttons: Query<'w, 's, UiButtonQueryItem<'static>, UiButtonFilter>,
    q_children: Query<'w, 's, &'static Children>,
    q_text: Query<'w, 's, &'static Text>,
    q_summary_texts: Query<'w, 's, (&'static Text, Option<&'static InheritedVisibility>)>,
    q_player: Query<'w, 's, LocalPlayerQueryItem<'static>, (With<PlayerSprite>, With<MainPlayer>)>,
    q_gear: Query<
        'w,
        's,
        (
            Option<&'static GearKind>,
            Option<&'static ItemName>,
            Option<&'static Toggleable>,
            Option<&'static Battery>,
            Option<&'static StatusText>,
            Option<&'static Electronic>,
        ),
    >,
    q_world_entities: Query<
        'w,
        's,
        (
            Entity,
            &'static Position,
            &'static Behavior,
            Option<&'static Toggleable>,
            Option<&'static SpectralInfluence>,
        ),
        (InteractiveWorldFilter, Without<PlayerSprite>),
    >,
    q_spectral_objects: Query<
        'w,
        's,
        (
            Entity,
            &'static Position,
            &'static Behavior,
            Option<&'static Toggleable>,
            &'static SpectralInfluence,
        ),
        (
            Without<Interactive>,
            Without<Door>,
            Without<Light>,
            Without<PlayerSprite>,
        ),
    >,
    q_remote_players: Query<
        'w,
        's,
        (Entity, &'static Position, &'static PlayerSprite),
        Without<MainPlayer>,
    >,
    q_hazard_orbs: Query<'w, 's, (Entity, &'static Position), With<VisibleMiasmaHazard>>,
}

fn collect_text_recursive(
    entity: Entity,
    q_children: &Query<&Children>,
    q_text: &Query<&Text>,
    out: &mut Vec<String>,
) {
    if let Ok(text) = q_text.get(entity) {
        let trimmed = text.0.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    if let Ok(children) = q_children.get(entity) {
        for child in children.iter() {
            collect_text_recursive(child, q_children, q_text, out);
        }
    }
}

pub(crate) fn build_button_label(
    entity: Entity,
    children: Option<&Children>,
    mi: Option<&MenuItemInteractive>,
    tbtn: Option<&TruckUIButton>,
    tab: Option<&TruckTab>,
    van_btn: Option<&VanLoadoutButton>,
    q_children: &Query<&Children>,
    q_text: &Query<&Text>,
) -> String {
    if let Some(van_btn) = van_btn {
        return format!("van_loadout:{:?}", van_btn.0);
    }

    if let Some(children) = children {
        let mut parts = Vec::new();
        for child in children.iter() {
            collect_text_recursive(child, q_children, q_text, &mut parts);
        }
        let joined = parts.join(" ");
        if !joined.is_empty() {
            return joined;
        }
    }

    if let Some(tbtn) = tbtn {
        return format!("{:?}", tbtn.class);
    }
    if let Some(tab) = tab {
        return tab.tabname.clone();
    }
    if let Some(mi) = mi {
        return format!("menu_{}", mi.identifier);
    }
    format!("button_{}", entity.to_bits())
}

pub(crate) fn handle_perception_requests(
    mut queues: ResMut<AgentCommandQueues>,
    p: PerceptionParams,
) {
    while let Some(reply) = queues.perception.pop_front() {
        let perception = build_perception(&p);
        let _ = reply.send(perception);
    }
}

fn build_perception(p: &PerceptionParams) -> PlayerPerception {
    let in_truck_ui = p
        .in_game_ui
        .as_ref()
        .is_some_and(|s| ***s == InGameUiState::Truck);
    let loadout_tab_selected = p.q_buttons.iter().any(|(_, _, _, _, _, tab, _, _, _, _)| {
        tab.is_some_and(|t| {
            t.contents == TabContents::Loadout && matches!(t.state, TabState::Selected)
        })
    });

    let mut ui_buttons = Vec::new();
    for (
        idx,
        (entity, _interaction, mi, mi_disabled, tbtn, tab, van_btn, children, inherited_vis, _btn),
    ) in p.q_buttons.iter().enumerate()
    {
        if inherited_vis.is_some_and(|v| *v == InheritedVisibility::HIDDEN) {
            continue;
        }
        if van_btn.is_some() && !(in_truck_ui && loadout_tab_selected) {
            continue;
        }

        let label = build_button_label(
            entity,
            children,
            mi,
            tbtn,
            tab,
            van_btn,
            &p.q_children,
            &p.q_text,
        );
        let kind = if van_btn.is_some() {
            "loadout_button"
        } else if tab.is_some() {
            "truck_tab"
        } else if tbtn.is_some() {
            "truck_button"
        } else if mi.is_some() {
            "menu_item"
        } else {
            "button"
        }
        .to_string();

        let disabled = mi_disabled.is_some()
            || tbtn.is_some_and(|b| b.disabled)
            || tab.is_some_and(|t| matches!(t.state, TabState::Disabled));

        let selected = mi.is_some_and(|m| m.selected)
            || tbtn.is_some_and(|b| matches!(b.status, TruckButtonState::Pressed))
            || tab.is_some_and(|t| matches!(t.state, TabState::Selected));

        ui_buttons.push(UiButtonInfo {
            index: idx,
            entity_bits: entity.to_bits(),
            label,
            kind,
            disabled,
            selected,
        });
    }

    let mut player_perception = None;
    let mut visible_entities = Vec::new();

    if let Some((
        _player_entity,
        pos,
        dir,
        vitals,
        stamina,
        gear,
        vis_data,
        in_truck,
        hiding,
        spectating,
        waypoint_queue,
    )) = p.q_player.iter().next()
    {
        let bpos = pos.to_board_position();
        let room = p
            .room_topology
            .as_ref()
            .and_then(|rt| rt.room_tiles.get(&bpos).cloned());

        let vitals_perception = match (vitals, stamina) {
            (Some(v), Some(s)) => Some(VitalsPerception {
                health: v.health,
                sanity: v.sanity,
                asphyxia_immediate: v.asphyxia_immediate,
                asphyxia_acute: v.asphyxia_acute,
                asphyxia_chronic: v.asphyxia_chronic,
                stamina: s.current,
                stamina_max: s.max,
                exhausted: s.exhausted,
            }),
            (Some(v), None) => Some(VitalsPerception {
                health: v.health,
                sanity: v.sanity,
                asphyxia_immediate: v.asphyxia_immediate,
                asphyxia_acute: v.asphyxia_acute,
                asphyxia_chronic: v.asphyxia_chronic,
                stamina: 0.0,
                stamina_max: 0.0,
                exhausted: false,
            }),
            _ => None,
        };

        let read_gear = |entity: Entity| -> Option<GearPerception> {
            let (gk, name, toggle, bat, st, elec) = p.q_gear.get(entity).ok()?;
            let kind = gk
                .map(|k| format!("{:?}", k))
                .unwrap_or_else(|| "None".to_string());
            let item_name = name
                .map(|n| n.0.clone())
                .unwrap_or_else(|| kind.clone());
            let status_text = st.and_then(|s| {
                if s.0.is_empty() {
                    None
                } else {
                    Some(s.0.clone())
                }
            });
            let glitching =
                elec.is_some_and(|e| e.glitch_timer > 0.0 || e.glitch_intensity > 0.0);

            Some(GearPerception {
                kind,
                name: item_name,
                is_on: toggle.map(|t| t.is_on),
                battery: bat.map(|b| b.level),
                status_text,
                glitching,
            })
        };

        let left_hand = None;
        let right_hand = gear.and_then(|g| g.resolved_active_hand().and_then(read_gear));
        let active_belt_slot = gear.and_then(|g| g.active_belt_index().map(|i| i as u8));
        let inventory = gear
            .map(|g| {
                g.inventory
                    .iter()
                    .filter_map(|&e| read_gear(e))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let belt = [
            gear.and_then(|g| g.belt[0].and_then(read_gear)),
            gear.and_then(|g| g.belt[1].and_then(read_gear)),
            gear.and_then(|g| g.belt[2].and_then(read_gear)),
            gear.and_then(|g| g.belt[3].and_then(read_gear)),
        ];
        let backpack = gear
            .map(|g| {
                g.backpack
                    .iter()
                    .map(|opt| opt.and_then(read_gear))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let overflow = gear.and_then(|g| g.overflow_entity().and_then(read_gear));
        let backpack_open = p.backpack_ui.as_ref().is_some_and(|b| b.is_open);
        let active_channel = p
            .backpack_ui
            .as_ref()
            .and_then(|b| b.active_channel.as_ref())
            .map(|ch| format!("{}: {:.0}%", ch.label(), ch.progress() * 100.0));

        player_perception = Some(LocalPlayerPerception {
            position: [pos.x, pos.y, pos.z],
            board_pos: [bpos.x as i32, bpos.y as i32, bpos.z as i32],
            direction: [dir.dx, dir.dy, dir.dz],
            room,
            in_truck: in_truck.is_some(),
            hiding: hiding.is_some(),
            spectating: spectating.is_some(),
            vitals: vitals_perception,
            left_hand,
            right_hand,
            active_belt_slot,
            inventory,
            belt,
            backpack,
            overflow,
            backpack_open,
            active_channel,
            waypoint_count: waypoint_queue.map(|wq| wq.0.len()).unwrap_or(0),
        });

        if let (Some(vis_data), Some(board)) = (vis_data, p.board_topology.as_ref()) {
            let light_grid = p.light_grid.as_deref();

            let mut push_behavior_entity =
                |entity: Entity,
                 e_pos: &Position,
                 behavior: &Behavior,
                 toggleable: Option<&Toggleable>,
                 spectral: Option<&SpectralInfluence>,
                 require_glow: bool| {
                    let e_bpos = e_pos.to_board_position();
                    let Some(idx) = e_bpos.ndidx_checked(board.map_size) else {
                        return;
                    };
                    let vis = vis_data.visibility_field.get(idx).copied().unwrap_or(0.0);
                    if vis <= 0.0 {
                        return;
                    }

                    let spectral_glow = match (spectral, light_grid) {
                        (Some(si), Some(lg)) => lg.light_field.get(idx).and_then(|lf| {
                            compute_spectral_glow(
                                si,
                                lf.additional.ultraviolet,
                                lf.additional.red,
                                lf.additional.infrared,
                            )
                        }),
                        _ => None,
                    };

                    if require_glow && spectral_glow.is_none() {
                        return;
                    }

                    let kind = classify_behavior_kind(behavior);
                    let label = if !behavior.p.object.name.is_empty() {
                        behavior.p.object.name.clone()
                    } else {
                        behavior.key_cvo().to_key_string()
                    };
                    let is_on = toggleable.map(|t| t.is_on).or_else(|| match behavior.state() {
                        TileState::On => Some(true),
                        TileState::Off => Some(false),
                        _ => None,
                    });
                    let is_open = if behavior.p.is_door {
                        Some(matches!(behavior.state(), TileState::Open))
                    } else {
                        None
                    };

                    visible_entities.push(VisibleEntityInfo {
                        entity_bits: entity.to_bits(),
                        kind,
                        label,
                        position: [e_pos.x, e_pos.y, e_pos.z],
                        board_pos: [e_bpos.x as i32, e_bpos.y as i32, e_bpos.z as i32],
                        distance: pos.distance(e_pos),
                        is_on,
                        is_open,
                        visibility: vis,
                        spectral_glow,
                    });
                };

            for (entity, e_pos, behavior, toggleable, spectral) in p.q_world_entities.iter() {
                push_behavior_entity(entity, e_pos, behavior, toggleable, spectral, false);
            }

            for (entity, e_pos, behavior, toggleable, spectral) in p.q_spectral_objects.iter() {
                push_behavior_entity(entity, e_pos, behavior, toggleable, Some(spectral), true);
            }

            for (entity, r_pos, ps) in p.q_remote_players.iter() {
                let r_bpos = r_pos.to_board_position();
                let vis = r_bpos
                    .ndidx_checked(board.map_size)
                    .and_then(|idx| vis_data.visibility_field.get(idx).copied())
                    .unwrap_or(0.0);
                if vis <= 0.0 {
                    continue;
                }

                visible_entities.push(VisibleEntityInfo {
                    entity_bits: entity.to_bits(),
                    kind: "player".to_string(),
                    label: format!("player_{}", ps.network_id.0),
                    position: [r_pos.x, r_pos.y, r_pos.z],
                    board_pos: [r_bpos.x as i32, r_bpos.y as i32, r_bpos.z as i32],
                    distance: pos.distance(r_pos),
                    is_on: None,
                    is_open: None,
                    visibility: vis,
                    spectral_glow: None,
                });
            }

            for (entity, o_pos) in p.q_hazard_orbs.iter() {
                let o_bpos = o_pos.to_board_position();
                let vis = o_bpos
                    .ndidx_checked(board.map_size)
                    .and_then(|idx| vis_data.visibility_field.get(idx).copied())
                    .unwrap_or(0.0);
                if vis <= 0.0 {
                    continue;
                }

                visible_entities.push(VisibleEntityInfo {
                    entity_bits: entity.to_bits(),
                    kind: "miasma_hazard_orb".to_string(),
                    label: "Miasma Hazard Orb".to_string(),
                    position: [o_pos.x, o_pos.y, o_pos.z],
                    board_pos: [o_bpos.x as i32, o_bpos.y as i32, o_bpos.z as i32],
                    distance: pos.distance(o_pos),
                    is_on: Some(false),
                    is_open: Some(false),
                    visibility: vis,
                    spectral_glow: None,
                });
            }
        }
    }

    let walkie_active = p
        .walkie_play
        .as_ref()
        .and_then(|w| w.current_voice_line.as_ref().map(|v| v.subtitle_text.clone()));

    let summary = if *p.ui_context.get() == UIContextState::Summary {
        let mut raw_lines = Vec::new();
        for (text, vis) in p.q_summary_texts.iter() {
            if vis.is_some_and(|v| *v == InheritedVisibility::HIDDEN) {
                continue;
            }
            let trimmed = text.0.trim();
            if !trimmed.is_empty() {
                raw_lines.push(trimmed.to_string());
            }
        }
        Some(build_summary_perception(raw_lines))
    } else {
        None
    };

    PlayerPerception {
        timestamp_secs: p.real_time.elapsed_secs_f64(),
        ui_context: format!("{:?}", **p.ui_context),
        in_game_ui: p.in_game_ui.as_ref().map(|s| format!("{:?}", ***s)),
        simulation_state: format!("{:?}", **p.sim_state),
        boot_state: format!("{:?}", **p.boot_state),
        paused: p.virtual_time.is_paused(),
        ui_buttons,
        player: player_perception,
        visible_entities,
        recent_audio: p.audio_log.entries.iter().cloned().collect(),
        walkie_active,
        summary,
    }
}

pub(crate) fn build_summary_perception(raw_lines: Vec<String>) -> SummaryPerception {
    let mut ghosts_unhaunted = None;
    let mut grade = None;
    let mut ghost_list = None;
    let mut final_score = None;
    let mut parsed_counts: Option<(u32, u32)> = None;

    for line in &raw_lines {
        if let Some(val) = line.strip_prefix("Ghosts unhaunted:") {
            let trimmed = val.trim().to_string();
            if let Some((left, right)) = trimmed.split_once('/')
                && let (Ok(unhaunted), Ok(total)) =
                    (left.trim().parse::<u32>(), right.trim().parse::<u32>())
            {
                parsed_counts = Some((unhaunted, total));
            }
            ghosts_unhaunted = Some(trimmed);
        } else if let Some(val) = line.strip_prefix("Grade Achieved:") {
            grade = Some(val.trim().to_string());
        } else if let Some(val) = line.strip_prefix("Ghost:") {
            ghost_list = Some(val.trim().to_string());
        } else if let Some(val) = line.strip_prefix("Final Score:") {
            final_score = Some(val.trim().to_string());
        }
    }

    let mission_successful = parsed_counts.and_then(|(unhaunted, total)| {
        if total == 0 {
            None
        } else if grade.as_deref() == Some("NA") {
            Some(false)
        } else {
            Some(unhaunted >= total)
        }
    });

    SummaryPerception {
        mission_successful,
        ghosts_unhaunted,
        grade,
        ghost_list,
        final_score,
        raw_lines,
    }
}

/// Computes the fair-play spectral glow visible on an entity under the current torch channels.
///
/// Mirrors `unlight-presentation`'s `SpectralParams::from` + `apply_spectral_modulation`:
/// polarity comes strictly from `charge_value` + `influence_type`, while `uv_charge` /
/// `red_charge` / `ir_charge` are light-exposure accumulators and never grant charge or polarity
/// on their own. Returns `None` unless a matching light channel (`> 0.02`) illuminates a charged
/// object (`charge_value.abs() > 0.1`).
pub(crate) fn compute_spectral_glow(
    spectral: &SpectralInfluence,
    uv: f32,
    red: f32,
    ir: f32,
) -> Option<String> {
    let has_charge = spectral.charge_value.abs() > 0.1;
    let has_att =
        has_charge && matches!(spectral.influence_type, SpectralInfluenceType::Attractive);
    let has_rep =
        has_charge && matches!(spectral.influence_type, SpectralInfluenceType::Repulsive);

    if uv > 0.02 && has_att {
        Some("uv_attractive".to_string())
    } else if red > 0.02 && has_rep {
        Some("red_repulsive".to_string())
    } else if ir > 0.02 && (has_att || has_rep) {
        Some("ir_unknown".to_string())
    } else {
        None
    }
}

pub(crate) fn classify_behavior_kind(behavior: &Behavior) -> String {
    if behavior.p.is_door {
        "door"
    } else if behavior.p.is_breaker {
        "breaker"
    } else if behavior.p.is_switch || behavior.p.is_room_switch {
        "switch"
    } else if behavior.p.is_light_source {
        "light"
    } else if behavior.p.is_npc {
        "npc"
    } else if behavior.p.is_van_entry {
        "van_entry"
    } else if behavior.p.object.hidingspot {
        "hiding_spot"
    } else if behavior.p.object.pickable {
        "pickable"
    } else {
        "interactive"
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::{build_summary_perception, compute_spectral_glow};
    use unlight_core::spectral::{SpectralInfluence, SpectralInfluenceType};

    #[test]
    fn compute_spectral_glow_fair_play_gating() {
        let att = SpectralInfluence {
            influence_type: SpectralInfluenceType::Attractive,
            charge_value: 0.6,
            uv_charge: 0.5,
            red_charge: 0.5,
            ir_charge: 0.5,
            ..Default::default()
        };
        let rep = SpectralInfluence {
            influence_type: SpectralInfluenceType::Repulsive,
            charge_value: 0.6,
            uv_charge: 0.5,
            red_charge: 0.5,
            ir_charge: 0.5,
            ..Default::default()
        };

        // Unlit haunted objects must never leak polarity.
        assert_eq!(compute_spectral_glow(&att, 0.0, 0.0, 0.0), None);
        assert_eq!(compute_spectral_glow(&rep, 0.0, 0.0, 0.0), None);

        // Wrong torch color reveals nothing.
        assert_eq!(compute_spectral_glow(&att, 0.0, 0.5, 0.0), None);
        assert_eq!(compute_spectral_glow(&rep, 0.5, 0.0, 0.0), None);

        // Matching UV / Red torches reveal polarity.
        assert_eq!(
            compute_spectral_glow(&att, 0.25, 0.0, 0.0).as_deref(),
            Some("uv_attractive")
        );
        assert_eq!(
            compute_spectral_glow(&rep, 0.0, 0.25, 0.0).as_deref(),
            Some("red_repulsive")
        );

        // IR torch reveals charge presence without polarity.
        assert_eq!(
            compute_spectral_glow(&att, 0.0, 0.0, 0.25).as_deref(),
            Some("ir_unknown")
        );
        assert_eq!(
            compute_spectral_glow(&rep, 0.0, 0.0, 0.25).as_deref(),
            Some("ir_unknown")
        );

        // Sub-threshold charge (<= 0.1) returns None even if light accumulators are high.
        let low_charge_att = SpectralInfluence {
            influence_type: SpectralInfluenceType::Attractive,
            charge_value: 0.1,
            uv_charge: 0.9,
            red_charge: 0.9,
            ir_charge: 0.9,
            ..Default::default()
        };
        let low_charge_rep = SpectralInfluence {
            influence_type: SpectralInfluenceType::Repulsive,
            charge_value: 0.05,
            uv_charge: 0.9,
            red_charge: 0.9,
            ir_charge: 0.9,
            ..Default::default()
        };
        assert_eq!(compute_spectral_glow(&low_charge_att, 0.5, 0.0, 0.5), None);
        assert_eq!(compute_spectral_glow(&low_charge_rep, 0.0, 0.5, 0.5), None);

        // Sub-threshold light (<= 0.02) returns None.
        assert_eq!(compute_spectral_glow(&att, 0.02, 0.0, 0.0), None);
        assert_eq!(compute_spectral_glow(&rep, 0.0, 0.02, 0.0), None);
        assert_eq!(compute_spectral_glow(&att, 0.0, 0.0, 0.02), None);
    }

    #[test]
    fn parse_summary_perception_success_and_failure() {
        let win = build_summary_perception(vec![
            "Mission Summary".into(),
            "Ghost: Bean Sidhe".into(),
            "Ghosts unhaunted: 1/1".into(),
            "Grade Achieved: A".into(),
            "Final Score: 1200 x 1.5 = 1800".into(),
        ]);
        assert_eq!(win.mission_successful, Some(true));
        assert_eq!(win.ghosts_unhaunted.as_deref(), Some("1/1"));
        assert_eq!(win.grade.as_deref(), Some("A"));
        assert_eq!(win.ghost_list.as_deref(), Some("Bean Sidhe"));
        assert_eq!(win.final_score.as_deref(), Some("1200 x 1.5 = 1800"));

        let loss = build_summary_perception(vec![
            "Ghost: Dullahan".into(),
            "Ghosts unhaunted: 0/1".into(),
            "Grade Achieved: F".into(),
        ]);
        assert_eq!(loss.mission_successful, Some(false));

        let dead = build_summary_perception(vec![
            "Ghosts unhaunted: 1/1".into(),
            "Grade Achieved: NA".into(),
        ]);
        assert_eq!(dead.mission_successful, Some(false));
    }
}
