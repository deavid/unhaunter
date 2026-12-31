use bevy::prelude::*;
use enum_iterator::Sequence;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::components::core::{Battery, Electronic};
use ungear_core::components::playergear::PlayerGear;
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use ungearitems_core::components::quartz::{QuartzStoneData, QuartzStoneSkin};
use ungearitems_core::components::redtorch::RedTorch;
use ungearitems_core::components::uvtorch::UVTorch;
use ungearitems_core::events::QuartzCrackedEvent;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::tags::GhostTag;
use uninteraction_core::interaction::{Toggleable, Triggered};
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::ownership::LocallyOwned;
use unspatial_core::position::Position;

use crate::metrics;

const MAX_CRACKS: u8 = 4;

pub(crate) fn update_uvtorch_skeleton(
    mut q_uvtorch: Query<(&mut UVTorch, &mut Battery, &Toggleable), With<LocallyOwned>>,
) {
    let measure = metrics::UVTORCH_UPDATE.time_measure();
    for (mut uvtorch, mut battery, toggle) in q_uvtorch.iter_mut() {
        uvtorch.enabled = toggle.is_on;
        battery.drain_rate = if uvtorch.enabled {
            crate::systems::common::DRAIN_RATE_SPECIALTY_TORCH
        } else {
            0.0
        };
    }
    measure.end_ms();
}

pub(crate) fn update_redtorch_skeleton(
    mut q_redtorch: Query<(&mut RedTorch, &mut Battery, &Toggleable), With<LocallyOwned>>,
) {
    let measure = metrics::REDTORCH_UPDATE.time_measure();
    for (mut redtorch, mut battery, toggle) in q_redtorch.iter_mut() {
        redtorch.enabled = toggle.is_on;
        battery.drain_rate = if redtorch.enabled {
            crate::systems::common::DRAIN_RATE_SPECIALTY_TORCH
        } else {
            0.0
        };
    }
    measure.end_ms();
}

pub(crate) fn update_flashlight_skeleton(
    mut commands: Commands,
    mut q_flashlight: Query<
        (
            Entity,
            &mut Flashlight,
            &mut Toggleable,
            &Battery,
            &Electronic,
            Option<&Triggered>,
        ),
        With<LocallyOwned>,
    >,
) {
    let measure = metrics::FLASHLIGHT_UPDATE.time_measure();
    for (entity, mut flashlight, mut toggle, battery, electronic, triggered) in
        q_flashlight.iter_mut()
    {
        if triggered.is_some() {
            if electronic.glitch_timer > 0.0 {
                // During EMI glitching / hunts, pressing the switch always cuts power to Off
                // instead of silently ignoring Triggered and leaving the light stuck on.
                flashlight.status = FlashlightStatus::Off;
            } else {
                let next_status = flashlight.status.next().unwrap_or_default();
                let is_battery_ok = battery.level > 0.0;
                if next_status == FlashlightStatus::Off || is_battery_ok {
                    flashlight.status = next_status;
                } else if flashlight.status != FlashlightStatus::Off {
                    flashlight.status = FlashlightStatus::Off;
                }
            }
            commands.entity(entity).remove::<Triggered>();
        }
        toggle.is_on = flashlight.status != FlashlightStatus::Off;
    }
    measure.end_ms();
}

pub(crate) fn update_videocam_skeleton(
    mut q_videocam: Query<(&Toggleable, &mut Battery), With<LocallyOwned>>,
) {
    let measure = metrics::VIDEOCAM_UPDATE.time_measure();
    for (toggle, mut battery) in q_videocam.iter_mut() {
        battery.drain_rate = if toggle.is_on {
            crate::systems::common::DRAIN_RATE_HIGH_EMITTER
        } else {
            0.0
        };
    }
    measure.end_ms();
}

/// Enforces the "One Active Light on Body" rule across carried items (`belt[0..4]` + `Overflow`).
/// Never touches `DeployedGear` on the floor or non-light items (`Thermometer`, `EMFMeter`, etc.).
#[allow(clippy::type_complexity)]
pub(crate) fn enforce_single_active_light_on_body(
    q_players: Query<(Entity, &PlayerGear, Option<&LocallyOwned>)>,
    q_kind: Query<&GearKind>,
    mut q_light_state: Query<(
        Option<&mut Toggleable>,
        Option<&mut Flashlight>,
        Option<&mut UVTorch>,
        Option<&mut RedTorch>,
    )>,
    local_player_role: Option<Res<unreplicon_core::resources::LocalPlayerRole>>,
    authority_role: Option<Res<unreplicon_core::resources::AuthorityRole>>,
    mut last_active_light: Local<std::collections::HashMap<Entity, Entity>>,
) {
    // On a dedicated server (AuthorityRole without LocalPlayerRole), clients own their
    // LocallyOwned light states; server only enforces on floor grab in handle_request_grab.
    if authority_role.is_some() && local_player_role.is_none() {
        return;
    }
    let require_local_owner = local_player_role.is_some();

    for (player_entity, gear, locally_owned) in q_players.iter() {
        if require_local_owner && locally_owned.is_none() {
            continue;
        }

        let mut carried_lights = Vec::new();
        for entity in gear
            .belt
            .iter()
            .copied()
            .flatten()
            .chain(gear.overflow_entity())
        {
            if !carried_lights.contains(&entity)
                && q_kind.get(entity).is_ok_and(GearKind::is_light_emitter)
            {
                carried_lights.push(entity);
            }
        }

        let active_lights: Vec<Entity> = carried_lights
            .iter()
            .copied()
            .filter(|&e| {
                q_light_state
                    .get(e)
                    .map(|(t, fl, uv, rt)| {
                        fl.is_some_and(|f| f.status != FlashlightStatus::Off)
                            || uv.is_some_and(|u| u.enabled)
                            || rt.is_some_and(|r| r.enabled)
                            || t.is_some_and(|t| t.is_on)
                    })
                    .unwrap_or(false)
            })
            .collect();

        if active_lights.is_empty() {
            last_active_light.remove(&player_entity);
            continue;
        }

        if active_lights.len() == 1 {
            last_active_light.insert(player_entity, active_lights[0]);
            continue;
        }

        // Multiple carried lights are ON: pick the newly activated / selected winner.
        let prev = last_active_light.get(&player_entity).copied();
        let active_hand = gear.resolved_active_hand();
        let winner = active_lights
            .iter()
            .copied()
            .find(|&e| Some(e) != prev && Some(e) == active_hand)
            .or_else(|| active_lights.iter().copied().find(|&e| Some(e) != prev))
            .or_else(|| {
                active_lights
                    .iter()
                    .copied()
                    .find(|&e| Some(e) == active_hand)
            })
            .unwrap_or(active_lights[0]);

        for other in active_lights {
            if other == winner {
                continue;
            }
            if let Ok((t, fl, uv, rt)) = q_light_state.get_mut(other) {
                if let Some(mut t) = t {
                    t.is_on = false;
                }
                if let Some(mut f) = fl {
                    f.status = FlashlightStatus::Off;
                }
                if let Some(mut u) = uv {
                    u.enabled = false;
                }
                if let Some(mut r) = rt {
                    r.enabled = false;
                }
            }
        }

        last_active_light.insert(player_entity, winner);
    }
}

#[derive(Component, Debug, Clone, Copy, Default)]
pub(crate) struct QuartzLogicState {
    pub cracked_time: f32,
    pub energy_absorbed: f32,
}

pub(crate) fn update_quartz_skeleton(
    mut commands: Commands,
    time: Res<Time>,
    difficulty: Res<CurrentDifficulty>,
    authority: Option<Res<unreplicon_core::resources::AuthorityRole>>,
    mut q_quartz: Query<(
        Entity,
        &mut QuartzStoneData,
        Option<&mut QuartzLogicState>,
        Option<&mut QuartzStoneSkin>,
        &Position,
        &EquipmentPosition,
    )>,
    mut q_ghost: Query<(&Position, &mut GhostSprite), With<GhostTag>>,
    mut ev_cracked: MessageWriter<QuartzCrackedEvent>,
) {
    let measure = metrics::UPDATE_QUARTZ_AND_GHOST.time_measure();
    let is_authority = authority.is_some();
    let dt = time.delta_secs();
    for (entity, mut quartz, o_state, mut o_skin, pos, _ep) in q_quartz.iter_mut() {
        let mut fallback_state = if o_state.is_none() {
            Some(
                o_skin
                    .as_ref()
                    .map(|skin| QuartzLogicState {
                        cracked_time: skin.cracked_time,
                        energy_absorbed: skin.energy_absorbed,
                    })
                    .unwrap_or_default(),
            )
        } else {
            None
        };

        let state: &mut QuartzLogicState = match o_state {
            Some(s) => s.into_inner(),
            None => fallback_state.as_mut().expect("initialized above"),
        };

        if is_authority {
            if state.energy_absorbed > 10.0 * difficulty.0.ghost_hunt_duration().sqrt()
                && quartz.cracks < MAX_CRACKS
            {
                state.energy_absorbed = 0.0;
                state.cracked_time = 5.0;
                quartz.cracks += 1;
                ev_cracked.write(QuartzCrackedEvent {
                    position: [pos.x, pos.y, pos.z, pos.visual_priority],
                });
            }

            for (ghost_pos, mut ghost) in q_ghost.iter_mut() {
                aux_quartz_update(&mut quartz, state, pos, ghost_pos, &mut ghost, dt);
            }
        }

        // Mirror accumulators into QuartzStoneSkin when present (client / PeerHost)
        // so the presentation layer keeps rendering absorbed energy.
        if let Some(ref mut skin) = o_skin {
            skin.cracked_time = state.cracked_time;
            skin.energy_absorbed = state.energy_absorbed;
        }

        if let Some(new_state) = fallback_state {
            commands.entity(entity).insert(new_state);
        }
    }
    measure.end_ms();
}

fn aux_quartz_update(
    quartz: &mut QuartzStoneData,
    state: &mut QuartzLogicState,
    gear_pos: &Position,
    ghost_pos: &Position,
    ghost: &mut GhostSprite,
    dt: f32,
) {
    const MIN_DIST: f32 = 5.0;
    const MIN_DIST2: f32 = MIN_DIST * MIN_DIST;
    let distance2 = gear_pos.distance2(ghost_pos);
    let dist_adj = (distance2 + MIN_DIST2) / MIN_DIST2;
    let dist_adj_recip = dist_adj.recip() - 0.2;
    let stone_health = MAX_CRACKS.saturating_sub(quartz.cracks) as f32 / MAX_CRACKS as f32;
    let strength =
        ghost.hunting * dt * dist_adj_recip.clamp(0.0, 1.0) * stone_health.clamp(0.0, 1.0).sqrt();
    if state.cracked_time > 0.0 {
        state.cracked_time -= dt;
        let strength = (strength * 1.0).min(ghost.hunting);
        ghost.hunting -= strength;
    } else if ghost.hunt_target {
        let strength = (strength * 8.0).min(ghost.hunting);
        ghost.hunting -= strength;
        state.energy_absorbed += strength;
    } else {
        let strength = (strength * 0.1).min(ghost.hunting);
        ghost.hunting -= strength;
        state.energy_absorbed += strength;
    }

    const RESTORE_SPEED: f32 = 0.1;
    state.energy_absorbed -= (RESTORE_SPEED * dt).min(state.energy_absorbed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn update_quartz_skeleton_cracks_without_skin() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.5));
        app.insert_resource(time);
        app.insert_resource(CurrentDifficulty::default());
        app.insert_resource(unreplicon_core::resources::AuthorityRole);
        app.add_message::<QuartzCrackedEvent>();
        app.add_systems(Update, update_quartz_skeleton);

        let quartz_entity = app
            .world_mut()
            .spawn((
                QuartzStoneData::default(),
                QuartzLogicState {
                    cracked_time: 0.0,
                    energy_absorbed: 999.0,
                },
                Position::new_i64(2, 2, 0),
                EquipmentPosition::Deployed,
            ))
            .id();

        app.update();

        let quartz = app.world().get::<QuartzStoneData>(quartz_entity).unwrap();
        assert_eq!(quartz.cracks, 1);
        assert!(app.world().get::<QuartzStoneSkin>(quartz_entity).is_none());
        let events = app.world().resource::<Messages<QuartzCrackedEvent>>();
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn single_active_light_excludes_other_carried_lights_but_keeps_sensors_and_deployed_lights() {
        let mut app = App::new();
        app.add_systems(
            Update,
            (
                update_flashlight_skeleton,
                update_uvtorch_skeleton,
                update_videocam_skeleton,
                enforce_single_active_light_on_body,
            )
                .chain(),
        );

        let flashlight = app
            .world_mut()
            .spawn((
                GearKind::Flashlight,
                Flashlight {
                    status: FlashlightStatus::Mid,
                },
                Toggleable { is_on: true },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                Electronic::default(),
                LocallyOwned,
            ))
            .id();
        let uv = app
            .world_mut()
            .spawn((
                GearKind::UVTorch,
                UVTorch { enabled: false },
                Toggleable { is_on: false },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                LocallyOwned,
            ))
            .id();
        let videocam = app
            .world_mut()
            .spawn((
                GearKind::Videocam,
                Toggleable { is_on: false },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                LocallyOwned,
            ))
            .id();
        let thermo = app
            .world_mut()
            .spawn((
                GearKind::Thermometer,
                Toggleable { is_on: true },
                LocallyOwned,
            ))
            .id();
        let deployed_uv = app
            .world_mut()
            .spawn((
                GearKind::UVTorch,
                UVTorch { enabled: true },
                Toggleable { is_on: true },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                EquipmentPosition::Deployed,
            ))
            .id();

        let mut pg = PlayerGear::default();
        pg.add_gear_auto(flashlight);
        pg.add_gear_auto(uv);
        pg.add_gear_auto(videocam);
        pg.add_gear_auto(thermo);
        let player = app.world_mut().spawn((pg, LocallyOwned)).id();

        // Frame 1: Flashlight is ON, Thermometer is ON, deployed UV on floor is ON.
        app.update();
        assert!(app.world().get::<Toggleable>(flashlight).unwrap().is_on);
        assert!(app.world().get::<Toggleable>(thermo).unwrap().is_on);
        assert!(app.world().get::<Toggleable>(deployed_uv).unwrap().is_on);

        // Frame 2: Turn UVTorch ON -> Flashlight must automatically shut OFF while Thermometer & deployed UV stay ON.
        app.world_mut().get_mut::<Toggleable>(uv).unwrap().is_on = true;
        app.update();
        assert!(app.world().get::<Toggleable>(uv).unwrap().is_on);
        assert!(app.world().get::<UVTorch>(uv).unwrap().enabled);
        assert!(!app.world().get::<Toggleable>(flashlight).unwrap().is_on);
        assert_eq!(
            app.world().get::<Flashlight>(flashlight).unwrap().status,
            FlashlightStatus::Off
        );
        assert!(app.world().get::<Toggleable>(thermo).unwrap().is_on);
        assert!(app.world().get::<Toggleable>(deployed_uv).unwrap().is_on);

        // Frame 3: Turn Videocam ON -> UVTorch must automatically shut OFF.
        app.world_mut()
            .get_mut::<Toggleable>(videocam)
            .unwrap()
            .is_on = true;
        app.update();
        assert!(app.world().get::<Toggleable>(videocam).unwrap().is_on);
        assert!(!app.world().get::<Toggleable>(uv).unwrap().is_on);
        assert!(!app.world().get::<UVTorch>(uv).unwrap().enabled);
        assert!(app.world().get::<Toggleable>(thermo).unwrap().is_on);

        // Frame 4: Grab an already-ON RedTorch into Overflow -> Videocam must shut OFF.
        let grabbed_red = app
            .world_mut()
            .spawn((
                GearKind::RedTorch,
                RedTorch { enabled: true },
                Toggleable { is_on: true },
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                LocallyOwned,
            ))
            .id();
        app.world_mut()
            .get_mut::<PlayerGear>(player)
            .unwrap()
            .place_grabbed_gear(grabbed_red);
        app.update();
        assert!(app.world().get::<Toggleable>(grabbed_red).unwrap().is_on);
        assert!(!app.world().get::<Toggleable>(videocam).unwrap().is_on);
        assert!(app.world().get::<Toggleable>(thermo).unwrap().is_on);
    }

    #[test]
    fn flashlight_turns_off_immediately_when_triggered_during_glitch() {
        let mut app = App::new();
        app.add_systems(Update, update_flashlight_skeleton);

        let low_fl = app
            .world_mut()
            .spawn((
                Flashlight {
                    status: FlashlightStatus::Low,
                },
                Toggleable { is_on: true },
                Battery {
                    level: 0.8,
                    drain_rate: 0.0,
                },
                Electronic {
                    glitch_timer: 0.5,
                    ..default()
                },
                LocallyOwned,
                Triggered,
            ))
            .id();
        let off_fl = app
            .world_mut()
            .spawn((
                Flashlight {
                    status: FlashlightStatus::Off,
                },
                Toggleable { is_on: false },
                Battery {
                    level: 0.8,
                    drain_rate: 0.0,
                },
                Electronic {
                    glitch_timer: 0.5,
                    ..default()
                },
                LocallyOwned,
                Triggered,
            ))
            .id();

        assert!(!FlashlightStatus::Low.predicted_toggle_is_on(0.8, 0.5));
        assert!(!FlashlightStatus::Off.predicted_toggle_is_on(0.8, 0.5));

        app.update();

        assert_eq!(
            app.world().get::<Flashlight>(low_fl).unwrap().status,
            FlashlightStatus::Off
        );
        assert!(!app.world().get::<Toggleable>(low_fl).unwrap().is_on);
        assert!(app.world().get::<Triggered>(low_fl).is_none());

        assert_eq!(
            app.world().get::<Flashlight>(off_fl).unwrap().status,
            FlashlightStatus::Off
        );
        assert!(!app.world().get::<Toggleable>(off_fl).unwrap().is_on);
        assert!(app.world().get::<Triggered>(off_fl).is_none());
    }

    #[test]
    fn aux_quartz_update_does_not_underflow_at_or_above_max_cracks() {
        let mut quartz = QuartzStoneData {
            cracks: MAX_CRACKS.saturating_add(2),
        };
        let mut state = QuartzLogicState::default();
        let pos = Position::new_i64(1, 1, 0);
        let mut ghost = GhostSprite {
            hunting: 1.0,
            hunt_target: true,
            ..default()
        };

        aux_quartz_update(&mut quartz, &mut state, &pos, &pos, &mut ghost, 0.1);
        assert!(ghost.hunting.is_finite());
        assert_eq!(ghost.hunting, 1.0);
        assert_eq!(state.energy_absorbed, 0.0);
    }
}
