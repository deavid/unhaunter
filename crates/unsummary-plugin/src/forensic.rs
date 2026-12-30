use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use std::collections::{BTreeMap, HashSet};
use unbehavior_core::behavior::Behavior;
use unboard_core::components::spawning::VanEntryPoint;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use ungear_core::components::core::ItemName;
use ungear_core::components::deployedgear::DeployedGear;
use unghost_core::components::logic::ghost_breach::GhostBreach;
use unghost_core::components::logic::ghost_influence::{GhostInfluence, InfluenceType};
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::events::{GhostInteractionEvent, GhostInteractionType};
use unghost_core::resources::haunt_state::HauntState;
use unghost_core::tags::GhostTag;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use unmission_core::summary::{
    ForensicEvidenceEntry, ForensicEvidenceStatus, ForensicFloorInfo, ForensicMissionSnapshot,
    ForensicPin, ForensicPinKind, SummaryData,
};
use unplayer_core::components::{PlayerSpectating, PlayerSprite};
use unreplicon_core::components::ServerGamePhase;
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use untruck_core::components::in_truck::InTruck;
use untruckui_plugin::{
    StaticBehaviorInput, build_static_blueprint_floors, format_tmx_floor_short,
    render_floor_blueprint_image,
};

/// Holds the rendered blueprint `Image` handles captured right before map teardown,
/// plus live mirrors of deployed floor gear and replicated `GhostGuess` during `InGame`
/// (before `Concluding`), so abandoned gear, confirmed evidences, and throw impacts remain
/// accurate even when the server despawns entities in the same tick that
/// `ServerGamePhase::Concluding` is replicated to clients.
#[derive(Resource, Debug, Default)]
pub(crate) struct SummaryBlueprintTextures {
    pub floors: BTreeMap<i32, Handle<Image>>,
    pub captured_for_mission: bool,
    pub live_deployed_gear: Vec<(Position, String)>,
    pub live_ghost_guess: Option<GhostGuess>,
}

/// Tracks which floor is currently displayed in the Summary Forensic Floorplan card.
#[derive(Resource, Debug, Default)]
pub(crate) struct SummaryFloorState {
    pub selected_floor: Option<i32>,
    pub rendered_floor: Option<i32>,
}

/// Syncs ghost object throw impacts from replicated `GhostGuess` (with local
/// `GhostInteractionEvent` fallback when no `GhostGuess` entity is present).
pub(crate) fn track_ghost_throw_impacts(
    mut ev_interaction: MessageReader<GhostInteractionEvent>,
    mut sd: ResMut<SummaryData>,
    q_guess: Query<&GhostGuess>,
    q_phase: Query<&ServerGamePhase>,
) {
    if q_phase.iter().any(|p| *p == ServerGamePhase::Concluding) {
        return;
    }
    if let Some(guess) = q_guess.iter().next() {
        sd.ghost_throw_impacts = sd.ghost_throw_impacts.max(guess.ghost_throw_impacts);
        ev_interaction.clear();
        return;
    }
    for ev in ev_interaction.read() {
        if ev.interaction_type == GhostInteractionType::Throw {
            sd.ghost_throw_impacts += 1;
        }
    }
}

/// Passively updates repellent refill excess, repellent spray misses, deployed gear, and
/// live `GhostGuess` cache while in `InGame`.
pub(crate) fn track_mission_economy_telemetry(
    mut sd: ResMut<SummaryData>,
    mut textures: ResMut<SummaryBlueprintTextures>,
    q_tracker: Query<&RepellentCraftTracker>,
    q_ghosts: Query<&GhostSprite, With<GhostTag>>,
    q_deployed_gear: Query<(&Position, Option<&ItemName>), With<DeployedGear>>,
    q_guess: Query<&GhostGuess>,
    q_phase: Query<&ServerGamePhase>,
) {
    if q_phase.iter().any(|p| *p == ServerGamePhase::Concluding) {
        return;
    }

    if let Some(guess) = q_guess.iter().next() {
        textures.live_ghost_guess = Some(guess.clone());
        sd.ghost_throw_impacts = sd.ghost_throw_impacts.max(guess.ghost_throw_impacts);
    }

    textures.live_deployed_gear.clear();
    for (pos, item_name) in q_deployed_gear.iter() {
        let label = item_name
            .map(|n| n.0.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Field Gear".to_string());
        textures.live_deployed_gear.push((*pos, label));
    }

    // 1st crafted repellent flask is covered by insurance on non-Hard+ contracts; each extra flask is billed.
    let crafted_max = q_tracker.iter().map(|t| t.crafted_count).max().unwrap_or(0);
    sd.repellents_crafted_count = sd
        .repellents_crafted_count
        .max(crafted_max)
        .max(sd.repellent_used_amt);
    let extra_from_crafts = crafted_max.saturating_sub(1);
    let extra_from_uses = sd.repellent_used_amt.saturating_sub(1);
    sd.extra_repellent_refills = extra_from_crafts.max(extra_from_uses);

    let total_misses: u32 = q_ghosts
        .iter()
        .map(|g| g.repellent_misses.max(0) as u32)
        .sum();
    sd.repellent_miss_excess = sd.repellent_miss_excess.max(total_misses);
}

/// Builds the evidence audit list comparing the true ghost's 5 evidences against the crew's
/// final `GhostGuess` journal marks.
pub(crate) fn build_evidence_audit(
    ghost_types: &[GhostType],
    guess: Option<&GhostGuess>,
) -> Vec<ForensicEvidenceEntry> {
    let mut actual_evidences = HashSet::new();
    for gt in ghost_types {
        for ev in gt.evidences() {
            actual_evidences.insert(ev);
        }
    }

    let mut out = Vec::new();
    for ev in Evidence::all() {
        let is_actual = actual_evidences.contains(&ev);
        let found = guess.is_some_and(|g| g.evidences_found.contains(&ev));
        let missing = guess.is_some_and(|g| g.evidences_missing.contains(&ev));

        let status = match (is_actual, found, missing) {
            (true, true, _) => Some(ForensicEvidenceStatus::Confirmed),
            (true, false, true) => Some(ForensicEvidenceStatus::WronglyDiscarded),
            (true, false, false) => Some(ForensicEvidenceStatus::Missed),
            (false, true, _) => Some(ForensicEvidenceStatus::FalseMark),
            (false, false, _) => None,
        };

        if let Some(status) = status {
            out.push(ForensicEvidenceEntry {
                evidence: ev,
                status,
            });
        }
    }
    out
}

fn z_to_tmx_floor(bt: &BoardTopology, z: i64) -> i32 {
    bt.z_floor_map
        .get(&(z.max(0) as usize))
        .copied()
        .unwrap_or(z as i32)
}

fn room_name_at(room_topology: &RoomTopology, bpos: &BoardPosition) -> String {
    room_topology
        .room_tiles
        .get(bpos)
        .cloned()
        .unwrap_or_else(|| "Exterior".to_string())
}

/// Captures `ForensicMissionSnapshot`, renders static floorplan blueprint textures, and counts
/// abandoned gear *before* `MissionExitSet::Teardown` resets `RoomTopology` or despawns entities.
#[allow(clippy::too_many_arguments)]
pub(crate) fn capture_forensic_snapshot(
    mut sd: ResMut<SummaryData>,
    mut textures: ResMut<SummaryBlueprintTextures>,
    mut floor_state: ResMut<SummaryFloorState>,
    mut images: Option<ResMut<Assets<Image>>>,
    bt: Option<Res<BoardTopology>>,
    bcf: Option<Res<BoardCollisionField>>,
    room_topology: Option<Res<RoomTopology>>,
    haunt_state: Option<Res<HauntState>>,
    q_van: Query<&Position, With<VanEntryPoint>>,
    q_behaviors: Query<(&Position, &Behavior)>,
    q_ghosts: Query<&GhostSprite, With<GhostTag>>,
    q_breaches: Query<&Position, With<GhostBreach>>,
    q_influences: Query<(&Position, &GhostInfluence, Option<&Behavior>)>,
    q_deployed_gear: Query<(&Position, Option<&ItemName>), With<DeployedGear>>,
    q_players: Query<(&Position, Has<InTruck>, Has<PlayerSpectating>), With<PlayerSprite>>,
    q_guess: Query<&GhostGuess>,
) {
    if textures.captured_for_mission {
        return;
    }
    textures.floors.clear();
    let mut snapshot = ForensicMissionSnapshot::default();

    // 1. Static Blueprint Floorplans
    if let (Some(bt), Some(bcf), Some(room_topology)) =
        (bt.as_deref(), bcf.as_deref(), room_topology.as_deref())
    {
        if bt.map_size != (0, 0, 0) && !room_topology.room_tiles.is_empty() {
            let van_entries: Vec<(f32, f32, i64)> = q_van
                .iter()
                .map(|p| (p.x, p.y, p.to_board_position().z))
                .collect();

            let static_behaviors: Vec<StaticBehaviorInput> = q_behaviors
                .iter()
                .filter(|(_, b)| {
                    b.p.is_door || b.p.is_breaker || b.p.is_wall || b.p.movement.stair_offset != 0
                })
                .map(|(p, b)| {
                    let bp = p.to_board_position();
                    StaticBehaviorInput {
                        x: bp.x,
                        y: bp.y,
                        z: bp.z,
                        is_door: b.p.is_door,
                        is_breaker: b.p.is_breaker,
                        is_wall: b.p.is_wall,
                        stair_offset: b.p.movement.stair_offset,
                        orientation: b.orientation(),
                    }
                })
                .collect();

            let floors = build_static_blueprint_floors(
                bt,
                bcf,
                room_topology,
                &van_entries,
                &static_behaviors,
            );

            // Order floors descending (top floor first, e.g. F1, F0, B1)
            let mut sorted_floors: Vec<_> = floors.into_iter().collect();
            sorted_floors.sort_by_key(|a| std::cmp::Reverse(a.0));

            for (tmx_floor, floor) in sorted_floors {
                if let Some(ref mut images_res) = images {
                    let (w, h, rgba) = render_floor_blueprint_image(&floor);
                    let mut image = Image::new(
                        Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                        TextureDimension::D2,
                        rgba,
                        TextureFormat::Rgba8UnormSrgb,
                        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
                    );
                    image.sampler = ImageSampler::nearest();
                    let handle = images_res.add(image);
                    textures.floors.insert(tmx_floor, handle);
                }

                snapshot.floors.push(ForensicFloorInfo {
                    tmx_floor,
                    label: format_tmx_floor_short(tmx_floor),
                    min_x: floor.min_x,
                    min_y: floor.min_y,
                    max_x: floor.max_x,
                    max_y: floor.max_y,
                    tex_w: floor.tex_w,
                    tex_h: floor.tex_h,
                });
            }
        }

        // 2. True Breach pin(s)
        for ghost in q_ghosts.iter() {
            let bp = &ghost.spawn_point;
            let tmx_floor = z_to_tmx_floor(bt, bp.z);
            snapshot.breach_pins.push(ForensicPin {
                kind: ForensicPinKind::TrueBreach,
                label: format!("Breach ({})", ghost.class),
                room_name: room_name_at(room_topology, bp),
                tmx_floor,
                x: bp.x as f32,
                y: bp.y as f32,
            });
        }
        if snapshot.breach_pins.is_empty() {
            for pos in q_breaches.iter() {
                let bp = pos.to_board_position();
                let tmx_floor = z_to_tmx_floor(bt, bp.z);
                snapshot.breach_pins.push(ForensicPin {
                    kind: ForensicPinKind::TrueBreach,
                    label: "True Breach".to_string(),
                    room_name: room_name_at(room_topology, &bp),
                    tmx_floor,
                    x: pos.x,
                    y: pos.y,
                });
            }
        }
        if snapshot.breach_pins.is_empty()
            && let Some(hs) = haunt_state.as_deref()
        {
            let bp = hs.breach_pos.to_board_position();
            if bp.x != 0 || bp.y != 0 || bp.z != 0 {
                let tmx_floor = z_to_tmx_floor(bt, bp.z);
                snapshot.breach_pins.push(ForensicPin {
                    kind: ForensicPinKind::TrueBreach,
                    label: "True Breach".to_string(),
                    room_name: room_name_at(room_topology, &bp),
                    tmx_floor,
                    x: hs.breach_pos.x,
                    y: hs.breach_pos.y,
                });
            }
        }

        // 3. Haunted Objects (Attractive / Repulsive)
        for (pos, influence, behavior) in q_influences.iter() {
            let bp = pos.to_board_position();
            let tmx_floor = z_to_tmx_floor(bt, bp.z);
            let kind = match influence.influence_type {
                InfluenceType::Attractive => ForensicPinKind::AttractiveObject,
                InfluenceType::Repulsive => ForensicPinKind::RepulsiveObject,
            };
            let label = behavior
                .map(|b| b.p.object.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| match influence.influence_type {
                    InfluenceType::Attractive => "Attractive Object".to_string(),
                    InfluenceType::Repulsive => "Repulsive Object".to_string(),
                });
            snapshot.haunted_object_pins.push(ForensicPin {
                kind,
                label,
                room_name: room_name_at(room_topology, &bp),
                tmx_floor,
                x: pos.x,
                y: pos.y,
            });
        }

        // 4. Abandoned Gear (DeployedGear on floor + players left outside the Van)
        let mut abandoned_count = 0u32;
        let live_deployed: Vec<(Position, String)> = q_deployed_gear
            .iter()
            .map(|(pos, item_name)| {
                let label = item_name
                    .map(|n| n.0.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Field Gear".to_string());
                (*pos, label)
            })
            .collect();
        let deployed_list: &[(Position, String)] = if !live_deployed.is_empty() {
            &live_deployed
        } else {
            &textures.live_deployed_gear
        };
        for (pos, label) in deployed_list {
            let bp = pos.to_board_position();
            let tmx_floor = z_to_tmx_floor(bt, bp.z);
            snapshot.abandoned_gear_pins.push(ForensicPin {
                kind: ForensicPinKind::AbandonedGear,
                label: label.clone(),
                room_name: room_name_at(room_topology, &bp),
                tmx_floor,
                x: pos.x,
                y: pos.y,
            });
            abandoned_count += 1;
        }
        // Any active (non-spectating) player still outside the Van at mission end leaves their
        // field kit unreturned unless already dead (handled by death extraction bills).
        for (pos, in_truck, spectating) in q_players.iter() {
            if !in_truck && !spectating {
                let bp = pos.to_board_position();
                let tmx_floor = z_to_tmx_floor(bt, bp.z);
                snapshot.abandoned_gear_pins.push(ForensicPin {
                    kind: ForensicPinKind::AbandonedGear,
                    label: "Unreturned Field Kit".to_string(),
                    room_name: room_name_at(room_topology, &bp),
                    tmx_floor,
                    x: pos.x,
                    y: pos.y,
                });
                abandoned_count += 1;
            }
        }
        sd.abandoned_gear_count = abandoned_count;
    } else {
        // Fallback when BoardTopology/RoomTopology is absent (e.g. minimal unit tests).
        let deployed_count = q_deployed_gear.iter().count() as u32;
        let outside_players = q_players
            .iter()
            .filter(|(_, in_truck, spectating)| !*in_truck && !*spectating)
            .count() as u32;
        sd.abandoned_gear_count = deployed_count + outside_players;
    }

    // 5. Evidence & Deduction Audit (fall back to live_ghost_guess if MissionGoalEntity
    // was already despawned on TearingDown before this snapshot ran on Join Clients).
    let live_guess = q_guess.iter().next();
    if let Some(g) = live_guess {
        sd.ghost_throw_impacts = sd.ghost_throw_impacts.max(g.ghost_throw_impacts);
    }
    let guess = live_guess.or(textures.live_ghost_guess.as_ref());
    snapshot.crew_guessed_ghost = guess.and_then(|g| g.ghost_type);
    snapshot.evidence_audit = build_evidence_audit(&sd.ghost_types, guess);

    // Choose default selected floor: Breach floor first, else highest available floor.
    floor_state.selected_floor = snapshot
        .breach_pins
        .first()
        .map(|p| p.tmx_floor)
        .or_else(|| snapshot.floors.first().map(|f| f.tmx_floor));
    floor_state.rendered_floor = None;

    sd.forensic = snapshot;
    textures.captured_for_mission = true;
    debug!(
        "Forensic snapshot captured: {} floors, {} breaches, {} haunted objs, {} abandoned gear",
        sd.forensic.floors.len(),
        sd.forensic.breach_pins.len(),
        sd.forensic.haunted_object_pins.len(),
        sd.abandoned_gear_count
    );
}

pub(crate) fn clear_forensic_textures(
    mut textures: ResMut<SummaryBlueprintTextures>,
    mut floor_state: ResMut<SummaryFloorState>,
) {
    textures.floors.clear();
    textures.captured_for_mission = false;
    textures.live_deployed_gear.clear();
    textures.live_ghost_guess = None;
    floor_state.selected_floor = None;
    floor_state.rendered_floor = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use undifficulty_core::current_difficulty::CurrentDifficulty;
    use unreplicon_core::components::MissionGoalEntity;

    #[test]
    fn live_ghost_guess_and_throw_impacts_survive_mission_goal_despawn() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<GhostInteractionEvent>();
        app.insert_resource(SummaryData::new(
            vec![GhostType::BeanSidhe],
            CurrentDifficulty::default(),
        ));
        app.init_resource::<SummaryBlueprintTextures>();
        app.init_resource::<SummaryFloorState>();

        let mut guess = GhostGuess {
            ghost_type: Some(GhostType::BeanSidhe),
            ghost_throw_impacts: 4,
            ..Default::default()
        };
        for ev in GhostType::BeanSidhe.evidences() {
            guess.evidences_found.insert(ev);
        }
        let goal_ent = app.world_mut().spawn((MissionGoalEntity, guess)).id();
        let phase_ent = app.world_mut().spawn(ServerGamePhase::InProgress).id();

        app.add_systems(
            Update,
            (track_ghost_throw_impacts, track_mission_economy_telemetry),
        );
        app.update();

        assert_eq!(app.world().resource::<SummaryData>().ghost_throw_impacts, 4);
        assert!(
            app.world()
                .resource::<SummaryBlueprintTextures>()
                .live_ghost_guess
                .is_some()
        );

        // Simulate server entering Concluding and despawning MissionGoalEntity in the same tick
        // before client capture_forensic_snapshot runs.
        *app.world_mut()
            .get_mut::<ServerGamePhase>(phase_ent)
            .unwrap() = ServerGamePhase::Concluding;
        app.world_mut().despawn(goal_ent);

        let mut snap_app = App::new();
        snap_app.add_plugins(MinimalPlugins);
        snap_app.insert_resource(app.world().resource::<SummaryData>().clone());
        let textures = SummaryBlueprintTextures {
            live_ghost_guess: app
                .world()
                .resource::<SummaryBlueprintTextures>()
                .live_ghost_guess
                .clone(),
            ..Default::default()
        };
        snap_app.insert_resource(textures);
        snap_app.init_resource::<SummaryFloorState>();
        snap_app.add_systems(Update, capture_forensic_snapshot);
        snap_app.update();

        let sd = snap_app.world().resource::<SummaryData>();
        assert_eq!(sd.forensic.crew_guessed_ghost, Some(GhostType::BeanSidhe));
        assert_eq!(sd.ghost_throw_impacts, 4);
        assert!(
            sd.forensic
                .evidence_audit
                .iter()
                .all(|e| e.status == ForensicEvidenceStatus::Confirmed),
            "Confirmed evidences must be preserved from live_ghost_guess after MissionGoalEntity despawn"
        );
    }
}
