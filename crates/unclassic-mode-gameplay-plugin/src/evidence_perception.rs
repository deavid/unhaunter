use bevy::prelude::*;
use bevy_platform::collections::HashSet;
use unboard_core::resources::visibility_data::VisibilityData;
use ungear_core::components::core::{Electronic, EvidenceSensor, PerceivedClarity};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::PlayerGear;
use unghost_core::components::logic::ghost_sprite::{GhostBehaviorDynamics, GhostSprite};
use unghost_core::components::presentation::ghost_orb_particle::GhostOrbParticle;
use unghost_core::components::presentation::spectral::SpectralClarity;
use unghost_core::resources::signals::GhostHuntSignals;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::resources::current_evidence_readings::CurrentEvidenceReadings;
use unlight_core::components::LightEmitter;
use unlight_core::resources::light_grid::LightGrid;
use unlight_core::types::light_type::LightType;
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerTag};
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::RemoteFeedKind;

const SAME_FLOOR_Z_THRESHOLD: f32 = 0.5;
const ORB_VISIBILITY_RANGE: f32 = 8.0;
const LIGHT_GHOST_RANGE: f32 = 6.0;
const LIGHT_VIEWPOINT_RANGE: f32 = 8.0;
const MIN_MANIFESTATION_ALPHA: f32 = 0.05;
const MIN_EVIDENCE_CLARITY: f32 = 0.05;

#[inline]
fn is_same_floor(a: &Position, b: &Position) -> bool {
    (a.z - b.z).abs() < SAME_FLOOR_Z_THRESHOLD
}

#[inline]
fn is_pos_visible(vis_data: Option<&VisibilityData>, pos: &Position) -> bool {
    let Some(vis) = vis_data else {
        return false;
    };
    let bpos = pos.to_board_position();
    let dims = vis.visibility_field.dim();
    bpos.ndidx_checked(dims)
        .and_then(|idx| vis.visibility_field.get(idx))
        .is_some_and(|v| *v > 0.0)
}

fn is_ghost_visible_for_evidence(
    evidence: Evidence,
    dynamics: Option<&GhostBehaviorDynamics>,
    spectral: Option<&SpectralClarity>,
) -> bool {
    if let Some(d) = dynamics {
        if d.visual_alpha_multiplier <= MIN_MANIFESTATION_ALPHA
            || d.get_clarity(evidence) <= MIN_EVIDENCE_CLARITY
        {
            return false;
        }
        if let Some(s) = spectral
            && s.alpha <= MIN_MANIFESTATION_ALPHA
        {
            return false;
        }
        true
    } else if let Some(s) = spectral {
        let ev_clarity = match evidence {
            Evidence::UVEctoplasm => s.uv,
            Evidence::RLPresence => s.rl,
            _ => return false,
        };
        s.alpha > MIN_MANIFESTATION_ALPHA && ev_clarity > MIN_EVIDENCE_CLARITY
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn update_current_evidence_readings_from_player_perception_system(
    mut evidence_readings: ResMut<CurrentEvidenceReadings>,
    player_query: Query<
        (Entity, &PlayerGear, &Position, Option<&VisibilityData>),
        (With<PlayerTag>, With<MainPlayer>, Without<PlayerSpectating>),
    >,
    q_all_player_gear: Query<(Entity, &PlayerGear)>,
    q_evidence_sensor: Query<(
        &EvidenceSensor,
        &Toggleable,
        &PerceivedClarity,
        Option<&Electronic>,
    )>,
    q_deployed_gear: Query<(Entity, &Position, &DeployedGear)>,
    q_ghost: Query<(
        &GhostSprite,
        &Position,
        Option<&GhostBehaviorDynamics>,
        Option<&SpectralClarity>,
    )>,
    q_orb: Query<&Position, With<GhostOrbParticle>>,
    q_light: Query<(Entity, &LightEmitter, &Toggleable, Option<&Position>)>,
    light_grid: If<Res<LightGrid>>,
    hunt_signals: Res<GhostHuntSignals>,
    active_vp: Option<Res<unspatial_core::viewpoint::ActiveViewpoint>>,
    time: Res<Time>,
) {
    let Some((player_entity, player_gear, player_pos, vis_data)) = player_query.iter().next()
    else {
        return;
    };
    let remote_vp = active_vp.as_deref().filter(|v| v.is_remote_feed());
    let view_pos = remote_vp.map(|v| &v.position).unwrap_or(player_pos);
    let is_remote_feed = remote_vp.is_some();

    let delta_time = time.delta_secs();
    let current_time = time.elapsed_secs_f64();

    // Check if any ghost is currently hunting (map-wide)
    let is_any_ghost_hunting = hunt_signals.any_hunting;

    let light_dims = light_grid.light_field.dim();

    // Helper closure to process a single piece of gear.
    // `orb_cam_pos` is `Some(pos)` only when this gear entity is an active handheld VideoCam
    // (local view) or a visible/watched deployed VideoCam, using that camera's own position.
    let mut process_gear = |entity: Entity,
                            status_vis: bool,
                            icon_vis: bool,
                            sound_vis: bool,
                            orb_cam_pos: Option<&Position>| {
        if let Ok((sensor, toggle, clarity, electronic)) = q_evidence_sensor.get(entity) {
            if !toggle.is_on {
                return;
            }

            let evidence = sensor.evidence;
            let mut c = 0.0f32;

            // If a hunt is active anywhere, electronic equipment cannot gather reliable evidence.
            // Also check for local glitching.
            if is_any_ghost_hunting
                || electronic.is_some_and(|e| e.glitch_intensity > 0.5 || e.glitch_timer > 0.1)
            {
                c = 0.0;
            } else {
                if status_vis {
                    c = c.max(clarity.from_status_text);
                }
                if icon_vis {
                    c = c.max(clarity.from_icon);
                }
                if sound_vis {
                    c = c.max(clarity.from_sound);
                }

                // Environmental fallbacks / Special Conditions
                if evidence == Evidence::FloatingOrbs
                    && let Some(cam_pos) = orb_cam_pos
                {
                    // Floating orbs are visible only when the camera tile is in-bounds and dark,
                    // and actual same-floor orbs have LOS from the active viewpoint.
                    let bpos = cam_pos.to_board_position();
                    let lux_opt = bpos
                        .ndidx_checked(light_dims)
                        .and_then(|idx| light_grid.light_field.get(idx))
                        .map(|l| l.lux);

                    if let Some(lux) = lux_opt
                        && lux < 0.5
                    {
                        let orbs_visible = q_orb.iter().any(|orb_pos| {
                            is_same_floor(orb_pos, cam_pos)
                                && orb_pos.distance(cam_pos) < ORB_VISIBILITY_RANGE
                                && is_pos_visible(vis_data, orb_pos)
                        });
                        if orbs_visible {
                            c = c.max(1.0);
                        }
                    }
                }
            }

            evidence_readings.report_clarity(evidence, c.clamp(0.0, 1.0), current_time, delta_time);
        }
    };

    // --- Active Hand & Unselected Belt Slots ---
    let active = player_gear.resolved_active_hand();
    if let Some(e) = active {
        let orb_cam_pos = (!is_remote_feed).then_some(player_pos);
        process_gear(e, true, true, true, orb_cam_pos);
    }

    for e in player_gear.belt.iter().copied().flatten() {
        if Some(e) != active {
            // Belt-clipped VideoCam is inactive for FloatingOrbs detection.
            process_gear(e, false, true, true, None);
        }
    }

    // --- Deployed Gear ---
    // Check all deployed gear with minimal visibility requirements from the active viewpoint.
    for (entity, gear_pos, _deployed) in q_deployed_gear.iter() {
        let dist = view_pos.distance(gear_pos);

        // Strict Floor Check: Gear on a different floor (Z-level) is ignored.
        // Assuming integer Z levels, a difference of >= 0.5 means a different floor.
        if !is_same_floor(view_pos, gear_pos) {
            continue;
        }

        // Approx 10 tiles ~ 15-20 meters.
        // The player/camera needs to be somewhat close to validly "perceive" the evidence.
        if dist < 8.0 {
            let mut is_visible = true;
            // Check visibility against obstructions (walls)
            if vis_data.is_some() {
                is_visible = is_pos_visible(vis_data, gear_pos);
            }

            // Visible nearby. Status text is small, readable if very close and visible.
            let can_read_status = is_visible && dist < 2.5;
            // Sound is audible if nearby; on remote CCTV monitors, rely strictly on visual cues.
            let can_hear = !is_remote_feed && dist < 6.5;
            // Icon is the gear sprite itself. Reduced significantly so player must be close to "see" the reading.
            let can_see_icon = is_visible && dist < 4.5;

            let allow_orb_check = is_visible
                && (!is_remote_feed || remote_vp.and_then(|vp| vp.entity) == Some(entity));
            let orb_cam_pos = allow_orb_check.then_some(gear_pos);

            process_gear(entity, can_read_status, can_see_icon, can_hear, orb_cam_pos);
        }
    }

    // --- Special Non-Gear Evidence ---
    // UV Ectoplasm: Requires visible, non-hunting ghost illuminated by UV Light.
    // RL Presence: Requires visible, non-hunting ghost illuminated by Red Light.
    if is_any_ghost_hunting {
        return;
    }

    let active_vp_entity = remote_vp.and_then(|v| v.entity);
    let mut active_owned_lights: HashSet<Entity> = HashSet::new();
    let mut teammate_carried_gear: HashSet<Entity> = HashSet::new();

    if !is_remote_feed {
        if let Some(e) = active {
            active_owned_lights.insert(e);
        }
        for e in player_gear.belt.iter().copied().flatten() {
            active_owned_lights.insert(e);
        }
    } else if remote_vp.and_then(|v| v.remote_kind()) == Some(RemoteFeedKind::Bodycam)
        && let Some(target_entity) = active_vp_entity
        && let Ok((_, remote_gear)) = q_all_player_gear.get(target_entity)
    {
        if let Some(e) = remote_gear.resolved_active_hand() {
            active_owned_lights.insert(e);
        }
        for e in remote_gear.belt.iter().copied().flatten() {
            active_owned_lights.insert(e);
        }
    }

    let owner_entity = if is_remote_feed {
        active_vp_entity
    } else {
        Some(player_entity)
    };
    for (p_entity, gear) in q_all_player_gear.iter() {
        if Some(p_entity) == owner_entity {
            continue;
        }
        if let Some(e) = gear.resolved_active_hand() {
            teammate_carried_gear.insert(e);
        }
        for e in gear.belt.iter().copied().flatten() {
            teammate_carried_gear.insert(e);
        }
        for e in gear.backpack.iter().copied().flatten() {
            teammate_carried_gear.insert(e);
        }
    }

    for (ghost_sprite, ghost_pos, dynamics, spectral) in q_ghost.iter() {
        if ghost_sprite.hunting > 0.0 || ghost_sprite.hunt_target {
            continue;
        }
        if !is_same_floor(view_pos, ghost_pos) || !is_pos_visible(vis_data, ghost_pos) {
            continue;
        }

        let ghost_evidences = ghost_sprite.class.evidences();
        for (light_entity, light, toggle, opt_light_pos) in q_light.iter() {
            if !toggle.is_on {
                continue;
            }
            let evidence = match light.light_type {
                LightType::UltraViolet => Evidence::UVEctoplasm,
                LightType::Red => Evidence::RLPresence,
                _ => continue,
            };
            if !ghost_evidences.contains(&evidence) {
                continue;
            }
            if !is_ghost_visible_for_evidence(evidence, dynamics, spectral) {
                continue;
            }

            let light_pos = if active_owned_lights.contains(&light_entity) {
                *view_pos
            } else if teammate_carried_gear.contains(&light_entity) {
                continue;
            } else if let Some(lpos) = opt_light_pos {
                if !is_same_floor(view_pos, lpos)
                    || lpos.distance(view_pos) >= LIGHT_VIEWPOINT_RANGE
                    || !is_pos_visible(vis_data, lpos)
                {
                    continue;
                }
                *lpos
            } else {
                continue;
            };

            if !is_same_floor(&light_pos, ghost_pos) {
                continue;
            }
            if light_pos.distance(ghost_pos) < LIGHT_GHOST_RANGE {
                evidence_readings.report_clarity(evidence, 1.0, current_time, delta_time);
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    use uncommon_states_core::UIContextState;
    use unmission_core::types::SimulationState;

    app.add_systems(
        Update,
        update_current_evidence_readings_from_player_perception_system
            .run_if(resource_exists::<LocalPlayerRole>)
            .run_if(in_state(UIContextState::InGame))
            .run_if(in_state(SimulationState::Ready)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::state::app::StatesPlugin;
    use bevy::time::TimeUpdateStrategy;
    use ndarray::Array3;
    use std::time::Duration;
    use uncommon_states_core::UIContextState;
    use ungear_core::components::playergear::ActiveHandSlot;
    use uninvestigation_core::ghost::GhostType;
    use unlight_core::types::light::LightFieldData;
    use unmission_core::types::SimulationState;
    use unspatial_core::direction::Direction;

    fn build_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, StatesPlugin));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            500,
        )));
        app.init_state::<UIContextState>();
        app.init_state::<SimulationState>();
        app.insert_resource(LocalPlayerRole);
        app.init_resource::<CurrentEvidenceReadings>();
        app.init_resource::<GhostHuntSignals>();
        app.insert_resource(LightGrid {
            light_field: Array3::from_elem((16, 16, 3), LightFieldData::default()),
            ..default()
        });
        app_setup(&mut app);
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::InGame);
        app.world_mut()
            .resource_mut::<NextState<SimulationState>>()
            .set(SimulationState::Ready);
        app.update();
        app
    }

    fn vis_all_visible() -> VisibilityData {
        VisibilityData {
            visibility_field: Array3::from_elem((16, 16, 3), 1.0_f32),
        }
    }

    fn clarity_of(app: &App, evidence: Evidence) -> f32 {
        app.world()
            .resource::<CurrentEvidenceReadings>()
            .get_reading(evidence)
            .map_or(0.0, |r| r.clarity)
    }

    fn spawn_player(app: &mut App, pos: Position, gear: PlayerGear, vis: VisibilityData) -> Entity {
        app.world_mut()
            .spawn((PlayerTag, MainPlayer, pos, gear, vis))
            .id()
    }

    fn spawn_torch(app: &mut App, light_type: LightType, pos: Option<Position>) -> Entity {
        let mut e = app.world_mut().spawn((
            LightEmitter {
                power: 20.0,
                color: Color::WHITE,
                light_type,
            },
            Toggleable { is_on: true },
        ));
        if let Some(p) = pos {
            e.insert(p);
        }
        e.id()
    }

    fn spawn_videocam(app: &mut App, deployed_pos: Option<Position>) -> Entity {
        let mut e = app.world_mut().spawn((
            EvidenceSensor {
                evidence: Evidence::FloatingOrbs,
            },
            Toggleable { is_on: true },
            PerceivedClarity::default(),
        ));
        if let Some(p) = deployed_pos {
            e.insert((
                p,
                DeployedGear {
                    direction: Direction::zero(),
                },
            ));
        }
        e.id()
    }

    fn spawn_uv_rl_ghost(app: &mut App, pos: Position) -> Entity {
        // Dullahan carries both UVEctoplasm and RLPresence.
        app.world_mut()
            .spawn((
                GhostSprite {
                    class: GhostType::Dullahan,
                    ..default()
                },
                pos,
                GhostBehaviorDynamics::default(),
            ))
            .id()
    }

    #[test]
    fn perception_gated_on_in_game_and_ready_and_excludes_spectator() {
        let mut app = build_app();
        let torch = spawn_torch(&mut app, LightType::UltraViolet, None);
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(torch);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        let player = spawn_player(
            &mut app,
            Position::new_i64(4, 4, 0),
            gear,
            vis_all_visible(),
        );
        spawn_uv_rl_ghost(&mut app, Position::new_i64(5, 4, 0));

        // Outside InGame -> must not ramp.
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::MainMenu);
        app.update();
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);

        // Back in InGame, but not Ready -> must not ramp.
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::InGame);
        app.world_mut()
            .resource_mut::<NextState<SimulationState>>()
            .set(SimulationState::Spawning);
        app.update();
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);

        // InGame + Ready, but spectating -> must not ramp.
        app.world_mut()
            .resource_mut::<NextState<SimulationState>>()
            .set(SimulationState::Ready);
        app.world_mut().entity_mut(player).insert(PlayerSpectating);
        app.update();
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
    }

    #[test]
    fn uv_and_rl_reject_teammate_torch() {
        let mut app = build_app();
        // Local player in the same room with NO torch of their own.
        spawn_player(
            &mut app,
            Position::new_i64(4, 4, 0),
            PlayerGear::default(),
            vis_all_visible(),
        );

        // Teammate carrying UV and RL torches right next to the ghost.
        let uv_torch = spawn_torch(
            &mut app,
            LightType::UltraViolet,
            Some(Position::new_i64(5, 4, 0)),
        );
        let rl_torch = spawn_torch(&mut app, LightType::Red, Some(Position::new_i64(5, 4, 0)));
        let mut teammate_gear = PlayerGear::default();
        teammate_gear.belt[0] = Some(uv_torch);
        teammate_gear.belt[1] = Some(rl_torch);
        teammate_gear.active_slot = Some(ActiveHandSlot::Belt(0));
        app.world_mut()
            .spawn((PlayerTag, Position::new_i64(5, 4, 0), teammate_gear));

        spawn_uv_rl_ghost(&mut app, Position::new_i64(5, 4, 0));

        app.update();
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
        assert_eq!(clarity_of(&app, Evidence::RLPresence), 0.0);
    }

    #[test]
    fn uv_and_rl_reject_far_or_different_floor_or_occluded_torch() {
        let mut app = build_app();
        let mut vis = vis_all_visible();
        // Occlude the ghost tile (5, 4, 0).
        vis.visibility_field[(5, 4, 0)] = 0.0;

        let uv_torch = spawn_torch(&mut app, LightType::UltraViolet, None);
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(uv_torch);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        spawn_player(&mut app, Position::new_i64(4, 4, 0), gear, vis);

        // Ghost behind wall at (5, 4, 0).
        let ghost = spawn_uv_rl_ghost(&mut app, Position::new_i64(5, 4, 0));
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);

        // Ghost on a different floor (visible in field, wrong z).
        app.world_mut()
            .entity_mut(ghost)
            .insert(Position::new_i64(5, 4, 1));
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);

        // Ghost far away on same floor.
        app.world_mut()
            .entity_mut(ghost)
            .insert(Position::new_i64(14, 14, 0));
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
    }

    #[test]
    fn uv_and_rl_reject_hunting_and_unmanifested_ghost() {
        let mut app = build_app();
        let uv_torch = spawn_torch(&mut app, LightType::UltraViolet, None);
        let rl_torch = spawn_torch(&mut app, LightType::Red, None);
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(uv_torch);
        gear.belt[1] = Some(rl_torch);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        spawn_player(
            &mut app,
            Position::new_i64(4, 4, 0),
            gear,
            vis_all_visible(),
        );

        let ghost = spawn_uv_rl_ghost(&mut app, Position::new_i64(5, 4, 0));

        // Ghost hunting flag set.
        app.world_mut()
            .entity_mut(ghost)
            .get_mut::<GhostSprite>()
            .unwrap()
            .hunting = 1.0;
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
        assert_eq!(clarity_of(&app, Evidence::RLPresence), 0.0);

        // Ghost not hunting, but visual alpha is faded out.
        app.world_mut()
            .entity_mut(ghost)
            .get_mut::<GhostSprite>()
            .unwrap()
            .hunting = 0.0;
        app.world_mut()
            .entity_mut(ghost)
            .get_mut::<GhostBehaviorDynamics>()
            .unwrap()
            .visual_alpha_multiplier = 0.0;
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
        assert_eq!(clarity_of(&app, Evidence::RLPresence), 0.0);
    }

    #[test]
    fn uv_and_rl_ramp_for_owned_torch_on_same_floor_with_los_and_visible_ghost() {
        let mut app = build_app();
        let uv_torch = spawn_torch(&mut app, LightType::UltraViolet, None);
        let rl_torch = spawn_torch(&mut app, LightType::Red, None);
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(uv_torch);
        gear.belt[1] = Some(rl_torch);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        spawn_player(
            &mut app,
            Position::new_i64(4, 4, 0),
            gear,
            vis_all_visible(),
        );
        spawn_uv_rl_ghost(&mut app, Position::new_i64(5, 4, 0));

        app.update();
        assert!(clarity_of(&app, Evidence::UVEctoplasm) > 0.0);
        assert!(clarity_of(&app, Evidence::RLPresence) > 0.0);
    }

    #[test]
    fn belt_clipped_videocam_does_not_ramp_floating_orbs() {
        let mut app = build_app();
        let cam = spawn_videocam(&mut app, None);
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(cam);
        // Active slot is None -> cam is belt-clipped/inactive.
        gear.active_slot = None;
        spawn_player(
            &mut app,
            Position::new_i64(4, 4, 0),
            gear,
            vis_all_visible(),
        );
        app.world_mut().spawn((
            Position {
                x: 5.0,
                y: 4.0,
                z: 0.15,
                visual_priority: 0.0,
            },
            GhostOrbParticle::new(10.0, 0.0, Vec3::new(5.0, 4.0, 0.15), 0.1),
        ));

        app.update();
        assert_eq!(clarity_of(&app, Evidence::FloatingOrbs), 0.0);
    }

    #[test]
    fn different_floor_oob_or_occluded_orbs_do_not_ramp_floating_orbs() {
        let mut app = build_app();
        let cam = spawn_videocam(&mut app, None);
        let mut gear = PlayerGear::default();
        gear.belt[0] = Some(cam);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));

        let mut vis = vis_all_visible();
        vis.visibility_field[(5, 4, 0)] = 0.0;
        let player = spawn_player(&mut app, Position::new_i64(4, 4, 0), gear, vis);

        // Occluded orb on same floor.
        let orb = app
            .world_mut()
            .spawn((
                Position {
                    x: 5.0,
                    y: 4.0,
                    z: 0.15,
                    visual_priority: 0.0,
                },
                GhostOrbParticle::new(10.0, 0.0, Vec3::new(5.0, 4.0, 0.15), 0.1),
            ))
            .id();
        app.update();
        assert_eq!(clarity_of(&app, Evidence::FloatingOrbs), 0.0);

        // Different floor orb (visible in field, wrong z).
        app.world_mut().entity_mut(orb).insert(Position {
            x: 5.0,
            y: 4.0,
            z: 1.15,
            visual_priority: 0.0,
        });
        app.update();
        assert_eq!(clarity_of(&app, Evidence::FloatingOrbs), 0.0);

        // Player/camera out of bounds of LightGrid (must NOT treat OOB as lux = 0.0).
        app.world_mut().entity_mut(orb).insert(Position {
            x: 4.0,
            y: 4.0,
            z: 0.15,
            visual_priority: 0.0,
        });
        app.world_mut()
            .entity_mut(player)
            .insert(Position::new_i64(99, 99, 0));
        app.update();
        assert_eq!(clarity_of(&app, Evidence::FloatingOrbs), 0.0);
    }

    #[test]
    fn deployed_videocam_uses_own_position_for_floating_orbs() {
        let mut app = build_app();
        // Player standing at (1, 1, 0) with no hand camera.
        spawn_player(
            &mut app,
            Position::new_i64(1, 1, 0),
            PlayerGear::default(),
            vis_all_visible(),
        );
        // Deployed camera at (6, 6, 0), within 8 tiles of player.
        spawn_videocam(&mut app, Some(Position::new_i64(6, 6, 0)));
        // Orb at (12, 6, 0.15): 6 tiles from deployed camera (< 8.0), 12.1 tiles from player (> 8.0).
        app.world_mut().spawn((
            Position {
                x: 12.0,
                y: 6.0,
                z: 0.15,
                visual_priority: 0.0,
            },
            GhostOrbParticle::new(10.0, 0.0, Vec3::new(12.0, 6.0, 0.15), 0.1),
        ));

        app.update();
        assert!(clarity_of(&app, Evidence::FloatingOrbs) > 0.0);
    }

    #[test]
    fn uv_and_rl_blind_truck_blocked_and_active_cctv_passes() {
        use unspatial_core::viewpoint::{ActiveViewpoint, ViewMode};

        let mut app = build_app();
        // Player in the truck on floor 0, far from ghost on floor 1.
        let mut vis = vis_all_visible();
        vis.visibility_field[(5, 5, 1)] = 0.0;
        let player = spawn_player(
            &mut app,
            Position::new_i64(0, 0, 0),
            PlayerGear::default(),
            vis,
        );

        // Ghost on floor 1 with dropped UV and Red torches right next to it.
        spawn_uv_rl_ghost(&mut app, Position::new_i64(5, 5, 1));
        spawn_torch(
            &mut app,
            LightType::UltraViolet,
            Some(Position::new_i64(5, 5, 1)),
        );
        spawn_torch(&mut app, LightType::Red, Some(Position::new_i64(5, 5, 1)));

        // (a) Blind truck (different floor + zero visibility) -> blocked.
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
        assert_eq!(clarity_of(&app, Evidence::RLPresence), 0.0);

        // (b) Active CCTV on wrong floor (z = 0) -> blocked.
        let cam_entity = spawn_videocam(&mut app, Some(Position::new_i64(4, 5, 0)));
        app.insert_resource(ActiveViewpoint {
            mode: ViewMode::RemoteFeed {
                entity: cam_entity,
                kind: RemoteFeedKind::Videocam,
            },
            position: Position::new_i64(4, 5, 0),
            direction: Direction::new_right(),
            entity: Some(cam_entity),
            ..default()
        });
        app.update();
        assert_eq!(clarity_of(&app, Evidence::UVEctoplasm), 0.0);
        assert_eq!(clarity_of(&app, Evidence::RLPresence), 0.0);

        // (c) Active CCTV on ghost's floor (z = 1) with visibility -> passes.
        app.world_mut().entity_mut(player).insert(vis_all_visible());
        app.insert_resource(ActiveViewpoint {
            mode: ViewMode::RemoteFeed {
                entity: cam_entity,
                kind: RemoteFeedKind::Videocam,
            },
            position: Position::new_i64(4, 5, 1),
            direction: Direction::new_right(),
            entity: Some(cam_entity),
            ..default()
        });
        app.update();
        assert!(clarity_of(&app, Evidence::UVEctoplasm) > 0.0);
        assert!(clarity_of(&app, Evidence::RLPresence) > 0.0);
    }
}
