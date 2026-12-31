use bevy::prelude::*;
use bevy_replicon::prelude::{Replicated, SendMode, ToClients};
use rand::prelude::*;
use unboard_core::components::spawning::VanEntryPoint;
use uncommon_app_core::random_seed;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use ungear_core::components::core::{Battery, DockedInVan, Electronic};
use ungear_core::components::deployedgear::DeployedGear;
use ungear_core::components::playergear::{ActiveHandSlot, BELT_SLOT_COUNT, PlayerGear};
use ungear_core::resources::spawner::GearSpawnerRegistry;
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use ungearitems_core::components::repellentflask::RepellentFlask;
use ungearitems_core::events::RepellentUsedEvent;
use ungearitems_core::events::RequestCraftRepellent;
use unghost_core::resources::haunt_state::HauntState;
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unnoise_core::weather::{VanPowerState, WeatherEventSignal};
use unreplicon_core::messages::ReplicatedSoundEvent;
use unreplicon_core::network_id::NetworkId;
use unreplicon_core::ownership::{LocallyOwned, Owner};
use unreplicon_core::repellent_tracker::RepellentCraftTracker;
use unreplicon_core::resources::AuthorityRole;
use unspatial_core::position::Position;

pub(crate) fn system_electronic_interference(
    haunt_state: Res<HauntState>,
    mut q_electronic: Query<(&Position, &mut Electronic, &Toggleable)>,
    time: Res<Time>,
) {
    let measure = crate::metrics::ELECTRONIC_INTERFERENCE.time_measure();
    let mut rng = random_seed::rng();
    let dt = time.delta_secs();

    for (pos, mut electronic, toggle) in q_electronic.iter_mut() {
        if electronic.glitch_timer > 0.0 {
            electronic.glitch_timer -= dt;
        }

        if let Some(ghost_pos) = &haunt_state.ghost_warning_position {
            let distance2 = pos.distance2(ghost_pos);
            if haunt_state.ghost_warning_intensity > 0.0001 && toggle.is_on {
                let effect_strength = haunt_state.ghost_warning_intensity
                    * (100.0 / distance2).min(1.0)
                    * electronic.sensitivity;

                electronic.glitch_intensity = effect_strength;

                if rng.random_range(0.0..1.0) < effect_strength.powi(2) {
                    electronic.glitch_timer = rng.random_range(0.2..0.6);
                }
            } else {
                electronic.glitch_intensity = 0.0;
            }
        } else {
            electronic.glitch_intensity = 0.0;
        }
    }
    measure.end_ms();
}

pub(crate) fn update_repellentflask_skeleton(
    mut q_repellent: Query<(
        Entity,
        &mut RepellentFlask,
        Has<LocallyOwned>,
        Has<DeployedGear>,
        Option<&EquipmentPosition>,
    )>,
    q_triggered: Query<&uninteraction_core::interaction::Triggered>,
    authority: Option<Res<AuthorityRole>>,
    mut commands: Commands,
    mut ev_repellent: MessageWriter<RepellentUsedEvent>,
) {
    let is_authority = authority.is_some();
    for (entity, mut repellent, is_locally_owned, has_deployed, ep) in q_repellent.iter_mut() {
        if matches!(ep, Some(EquipmentPosition::Backpacked)) {
            continue;
        }
        let is_deployed = has_deployed || matches!(ep, Some(EquipmentPosition::Deployed));
        if !is_locally_owned && !(is_authority && is_deployed) {
            continue;
        }

        if is_locally_owned
            && q_triggered.get(entity).is_ok()
            && !repellent.active
            && repellent.qty > 0
            && repellent.liquid_content.is_some()
        {
            repellent.active = true;
            commands
                .entity(entity)
                .remove::<uninteraction_core::interaction::Triggered>();
        }

        if repellent.active {
            let mut rng = random_seed::rng();
            if rng.random_range(0.0..1.0) <= 0.5 {
                if repellent.qty == RepellentFlask::MAX_QTY {
                    ev_repellent.write(RepellentUsedEvent);
                }
                repellent.qty -= 1;
                if repellent.qty <= 0 {
                    repellent.qty = 0;
                    repellent.active = false;
                }
            }
        }
    }
}

/// Spec 13 §3.1 active field battery drain rates (fraction of full battery per second).
pub(crate) const DRAIN_RATE_HIGH_EMITTER: f32 = 1.0 / 360.0; // Videocam NV, SpiritBox (~6.0 min)
pub(crate) const DRAIN_RATE_SPECIALTY_TORCH: f32 = 1.0 / 450.0; // UVTorch, RedTorch (~7.5 min)
pub(crate) const DRAIN_RATE_CONTINUOUS_SENSOR: f32 = 1.0 / 600.0; // Sensors & meters (~10.0 min)
pub(crate) const DRAIN_RATE_FLASHLIGHT_LOW: f32 = 1.0 / 840.0; // ~14 min
pub(crate) const DRAIN_RATE_FLASHLIGHT_MID: f32 = 1.0 / 540.0; // ~9 min
pub(crate) const DRAIN_RATE_FLASHLIGHT_HIGH: f32 = 1.0 / 330.0; // ~5.5 min

pub(crate) fn active_battery_drain_rate(
    kind: Option<&GearKind>,
    flashlight: Option<&Flashlight>,
    fallback_rate: f32,
) -> f32 {
    if let Some(fl) = flashlight {
        return match fl.status {
            FlashlightStatus::Off => 0.0,
            FlashlightStatus::Low => DRAIN_RATE_FLASHLIGHT_LOW,
            FlashlightStatus::Mid => DRAIN_RATE_FLASHLIGHT_MID,
            FlashlightStatus::High => DRAIN_RATE_FLASHLIGHT_HIGH,
        };
    }
    match kind {
        Some(GearKind::Videocam | GearKind::SpiritBox) => DRAIN_RATE_HIGH_EMITTER,
        Some(GearKind::UVTorch | GearKind::RedTorch) => DRAIN_RATE_SPECIALTY_TORCH,
        Some(
            GearKind::Thermometer
            | GearKind::EMFMeter
            | GearKind::GeigerCounter
            | GearKind::Recorder
            | GearKind::MotionSensor
            | GearKind::EStaticMeter
            | GearKind::IonMeter
            | GearKind::ThermalImager
            | GearKind::Photocam,
        ) => DRAIN_RATE_CONTINUOUS_SENSOR,
        Some(GearKind::Flashlight) => DRAIN_RATE_FLASHLIGHT_MID,
        _ => fallback_rate,
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn system_battery_drain(
    time: Res<Time>,
    difficulty: Option<Res<CurrentDifficulty>>,
    mut q_battery: Query<
        (
            &mut Battery,
            &mut Toggleable,
            Option<&GearKind>,
            Option<&mut Flashlight>,
            Option<&Electronic>,
        ),
        Without<DockedInVan>,
    >,
) {
    let measure = crate::metrics::BATTERY_DRAIN.time_measure();
    let dt = time.delta_secs();
    let tutorial_mult = match difficulty.as_deref() {
        Some(d)
            if matches!(
                d.0,
                Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2
            ) =>
        {
            0.5
        }
        _ => 1.0,
    };

    for (mut battery, mut toggle, kind, mut flashlight, electronic) in q_battery.iter_mut() {
        if toggle.is_on {
            let base_rate =
                active_battery_drain_rate(kind, flashlight.as_deref(), battery.drain_rate);
            battery.drain_rate = base_rate;
            let emi_mult = match electronic {
                Some(e) if e.glitch_intensity > 0.25 => 1.0 + 2.5 * e.glitch_intensity,
                _ => 1.0,
            };
            battery.level -= base_rate * emi_mult * tutorial_mult * dt;
            if battery.level <= 0.0 {
                battery.level = 0.0;
                toggle.is_on = false;
                battery.drain_rate = 0.0;
                if let Some(fl) = flashlight.as_deref_mut() {
                    fl.status = FlashlightStatus::Off;
                }
            }
        } else if battery.drain_rate != 0.0 {
            battery.drain_rate = 0.0;
        }
    }
    measure.end_ms();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlaskSlot {
    Belt(usize),
    Overflow,
    Backpack(usize),
}

fn find_existing_flask_slot(
    p_gear: &PlayerGear,
    q_repellent: &Query<&RepellentFlask>,
) -> Option<(Entity, FlaskSlot, RepellentFlask)> {
    // Prefer active slot, then belt, overflow, and backpack.
    if let Some(ActiveHandSlot::Belt(idx)) = p_gear.active_slot
        && let Some(e) = p_gear.belt.get(idx as usize).copied().flatten()
        && let Ok(repellent) = q_repellent.get(e)
    {
        return Some((e, FlaskSlot::Belt(idx as usize), repellent.clone()));
    }
    if let Some(e) = p_gear.overflow_entity()
        && let Ok(repellent) = q_repellent.get(e)
    {
        return Some((e, FlaskSlot::Overflow, repellent.clone()));
    }
    for (idx, slot) in p_gear.belt.iter().enumerate() {
        if let Some(e) = slot
            && let Ok(repellent) = q_repellent.get(*e)
        {
            return Some((*e, FlaskSlot::Belt(idx), repellent.clone()));
        }
    }
    for (idx, slot) in p_gear.backpack.iter().enumerate() {
        if let Some(e) = slot
            && let Ok(repellent) = q_repellent.get(*e)
        {
            return Some((*e, FlaskSlot::Backpack(idx), repellent.clone()));
        }
    }
    None
}

/// Places a newly crafted `RepellentFlask` entity into `p_gear` using the 4-belt + 8-backpack API.
/// Returns `(stowed_to_backpack, despawn_entity)`:
/// - `stowed_to_backpack`: entity moved into the backpack (caller should force `Toggleable.is_on = false`).
/// - `despawn_entity`: entity that could not fit in belt or backpack and should be despawned.
fn place_crafted_repellent_in_gear(
    p_gear: &mut PlayerGear,
    new_entity: Entity,
    old_slot: Option<FlaskSlot>,
    is_belt_light: [bool; BELT_SLOT_COUNT],
) -> (Option<Entity>, Option<Entity>) {
    p_gear.ensure_backpack_capacity();
    let mut stowed = None;
    let mut to_despawn = None;

    if let Some(slot) = old_slot {
        match slot {
            FlaskSlot::Belt(idx) => {
                p_gear.belt[idx] = Some(new_entity);
                p_gear.active_slot = Some(ActiveHandSlot::Belt(idx as u8));
            }
            FlaskSlot::Overflow => {
                p_gear.active_slot = Some(ActiveHandSlot::Overflow(new_entity));
            }
            FlaskSlot::Backpack(idx) => {
                p_gear.backpack[idx] = Some(new_entity);
            }
        }
    } else if let Some(free_idx) = p_gear.belt.iter().position(Option::is_none) {
        p_gear.belt[free_idx] = Some(new_entity);
        p_gear.active_slot = Some(ActiveHandSlot::Belt(free_idx as u8));
    } else {
        // Belt is full: prefer displacing a non-light belt item (active slot if non-light,
        // else first non-light belt slot) rather than a LightEmitter.
        let target_idx = p_gear
            .active_belt_index()
            .filter(|&i| i < BELT_SLOT_COUNT && !is_belt_light[i])
            .or_else(|| (0..BELT_SLOT_COUNT).find(|&i| !is_belt_light[i]))
            .or_else(|| p_gear.active_belt_index().filter(|&i| i < BELT_SLOT_COUNT))
            .unwrap_or(0);
        if let Some(displaced) = p_gear.belt[target_idx].take() {
            if let Some(bag_idx) = p_gear.backpack.iter().position(Option::is_none) {
                p_gear.backpack[bag_idx] = Some(displaced);
                stowed = Some(displaced);
            } else {
                to_despawn = Some(displaced);
            }
        }
        p_gear.belt[target_idx] = Some(new_entity);
        p_gear.active_slot = Some(ActiveHandSlot::Belt(target_idx as u8));
    }

    p_gear.sync_legacy_mirrors();
    (stowed, to_despawn)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_craft_repellent_request(
    mut ev_craft: MessageReader<RequestCraftRepellent>,
    mut q_gear: Query<(&mut PlayerGear, &Owner, Option<&Position>)>,
    q_van_entry: Query<&Position, With<VanEntryPoint>>,
    gear_registry: Res<GearSpawnerRegistry>,
    q_gearkind: Query<&GearKind>,
    q_repellent: Query<&RepellentFlask>,
    mut q_toggle: Query<&mut Toggleable>,
    mut q_crafttracker: Query<&mut RepellentCraftTracker>,
    mut van_power: Option<ResMut<VanPowerState>>,
    mut ev_weather_signals: Option<MessageWriter<WeatherEventSignal>>,
    mut ev_replicated_sound: MessageWriter<ToClients<ReplicatedSoundEvent>>,
    mut commands: Commands,
) {
    let events: Vec<RequestCraftRepellent> = ev_craft.read().cloned().collect();
    if events.is_empty() {
        return;
    }
    let Ok(mut craft_tracker) = q_crafttracker.single_mut() else {
        return;
    };

    debug!(
        "REPELLENT: authority craft handler received {} request(s)",
        events.len()
    );

    for ev in events {
        let ghost_type = ev.ghost_type;

        let Ok((mut p_gear, player_owner, player_pos)) = q_gear.get_mut(ev.player_entity) else {
            warn!(
                "REPELLENT: craft handler received request for entity {:?} but could not find its PlayerGear",
                ev.player_entity
            );
            continue;
        };

        debug!(
            "REPELLENT: processing craft request ghost_type={:?} for player {:?} with gear state belt={:?} active_slot={:?} backpack={:?}",
            ghost_type, ev.player_entity, p_gear.belt, p_gear.active_slot, p_gear.backpack
        );

        // 1) Find an existing RepellentFlask in any belt/overflow/backpack slot.
        let old_flask = find_existing_flask_slot(&p_gear, &q_repellent);
        let is_full_old_repellent = {
            if let Some((_, _, repellent)) = &old_flask {
                !repellent.active
                    && repellent.liquid_content.is_some()
                    && repellent.qty == RepellentFlask::MAX_QTY
            } else {
                false
            }
        };
        if !is_full_old_repellent && !craft_tracker.can_craft() {
            warn!("REPELLENT: Can't craft - missing compatible flask");
            return;
        }
        if !is_full_old_repellent
            && let Some(ref mut vp) = van_power
            && let Err(reason) = vp.consume_repellent_craft_burst()
        {
            warn!("REPELLENT: Craft blocked by Van UPS lockout: {reason}");
            if let Some(ref mut writer) = ev_weather_signals {
                writer.write(WeatherEventSignal::RepellentUpsLockedOut);
            }
            // Always enqueue into pending_signals so authoritative weather sync broadcasts it to MP clients.
            vp.pending_signals
                .push(WeatherEventSignal::RepellentUpsLockedOut);
            continue;
        }

        let new_entity = gear_registry.spawn(&mut commands, GearKind::RepellentFlask);
        let rng_val = random_seed::heavy_rng_seed();
        let net_id = NetworkId(rng_val.max(1000));

        let mut ec = commands.entity(new_entity);
        ec.insert((
            net_id,
            Replicated,
            Owner(player_owner.0),
            unreplicon_core::components::SimulationAuthorized,
        ));

        ec.insert(RepellentFlask {
            liquid_content: Some(ghost_type),
            qty: RepellentFlask::MAX_QTY,
            active: false,
        });

        let (old_e, old_slot) = match old_flask {
            Some((e, slot, _)) => (Some(e), Some(slot)),
            None => (None, None),
        };
        let is_belt_light = std::array::from_fn(|i| {
            p_gear.belt[i]
                .and_then(|e| q_gearkind.get(e).ok())
                .is_some_and(GearKind::is_light_emitter)
        });
        let (stowed, to_despawn) =
            place_crafted_repellent_in_gear(&mut p_gear, new_entity, old_slot, is_belt_light);
        if let Some(old_e) = old_e {
            commands.entity(old_e).despawn();
        }
        if let Some(stowed_e) = stowed
            && let Ok(mut tog) = q_toggle.get_mut(stowed_e)
        {
            tog.is_on = false;
        }
        if let Some(despawn_e) = to_despawn {
            commands.entity(despawn_e).despawn();
        }
        if !is_full_old_repellent {
            // If we had an old repellent was a full bottle of something, we do not charge craft. Swap is for free.
            craft_tracker.craft();
        }
        let position = player_pos
            .copied()
            .or_else(|| q_van_entry.iter().next().copied())
            .map(|p| [p.x, p.y, p.z]);
        ev_replicated_sound.write(ToClients {
            mode: SendMode::Broadcast,
            message: ReplicatedSoundEvent {
                sound_file: "sounds/effects-dingdingding.ogg".to_string(),
                volume: 1.0,
                position,
                triggerer: player_owner.0,
                zone: Some(1), // Matches untruck_core::components::in_truck::TRUCK_ACOUSTIC_ZONE
            },
        });
        debug!(
            "REPELLENT: finished craft request ghost_type={:?} resulting gear state belt={:?} active_slot={:?} right={:?} inventory={:?}",
            ghost_type, p_gear.belt, p_gear.active_slot, p_gear.right_hand, p_gear.inventory
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployed_active_repellent_drains_on_authority_without_locally_owned() {
        let mut auth_app = App::new();
        auth_app.insert_resource(AuthorityRole);
        auth_app.add_message::<RepellentUsedEvent>();
        auth_app.add_systems(Update, update_repellentflask_skeleton);

        let flask = auth_app
            .world_mut()
            .spawn((
                RepellentFlask {
                    liquid_content: None,
                    qty: 6,
                    active: true,
                },
                DeployedGear {
                    direction: unspatial_core::direction::Direction::zero(),
                },
                EquipmentPosition::Deployed,
            ))
            .id();

        for _ in 0..80 {
            auth_app.update();
        }
        let state = auth_app.world().get::<RepellentFlask>(flask).unwrap();
        assert_eq!(state.qty, 0, "expected deployed active flask to drain to 0");
        assert!(!state.active, "expected drained flask to deactivate");

        // Pure client (no AuthorityRole, no LocallyOwned) must NOT locally drain.
        let mut client_app = App::new();
        client_app.add_message::<RepellentUsedEvent>();
        client_app.add_systems(Update, update_repellentflask_skeleton);
        let cli_flask = client_app
            .world_mut()
            .spawn((
                RepellentFlask {
                    liquid_content: None,
                    qty: 6,
                    active: true,
                },
                DeployedGear {
                    direction: unspatial_core::direction::Direction::zero(),
                },
                EquipmentPosition::Deployed,
            ))
            .id();
        for _ in 0..40 {
            client_app.update();
        }
        assert_eq!(
            client_app
                .world()
                .get::<RepellentFlask>(cli_flask)
                .unwrap()
                .qty,
            6
        );
    }

    #[test]
    fn craft_repellent_uses_free_belt_slot_and_selects_flask() {
        let mut gear = PlayerGear::default();
        let flash = Entity::from_raw_u32(1).unwrap();
        let flask = Entity::from_raw_u32(2).unwrap();
        gear.belt[0] = Some(flash);
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();

        let (stowed, despawn) =
            place_crafted_repellent_in_gear(&mut gear, flask, None, [true, false, false, false]);
        assert_eq!(stowed, None);
        assert_eq!(despawn, None);
        assert_eq!(gear.belt[1], Some(flask));
        assert_eq!(gear.active_slot, Some(ActiveHandSlot::Belt(1)));
        assert_eq!(gear.resolved_active_hand(), Some(flask));
        assert_eq!(gear.right_hand, Some(flask));
    }

    #[test]
    fn craft_repellent_when_belt_full_stows_non_light_item_even_if_light_is_selected() {
        let mut gear = PlayerGear::default();
        let light = Entity::from_raw_u32(10).unwrap();
        let thermo = Entity::from_raw_u32(11).unwrap();
        let emf = Entity::from_raw_u32(12).unwrap();
        let salt = Entity::from_raw_u32(13).unwrap();
        let flask = Entity::from_raw_u32(99).unwrap();
        gear.belt = [Some(light), Some(thermo), Some(emf), Some(salt)];
        // Light in belt[0] is selected, so it must NOT be displaced when belt[1..4] are non-lights.
        gear.active_slot = Some(ActiveHandSlot::Belt(0));
        gear.sync_legacy_mirrors();

        let (stowed, despawn) =
            place_crafted_repellent_in_gear(&mut gear, flask, None, [true, false, false, false]);
        assert_eq!(stowed, Some(thermo));
        assert_eq!(despawn, None);
        assert_eq!(gear.belt[0], Some(light));
        assert_eq!(gear.belt[1], Some(flask));
        assert_eq!(gear.backpack[0], Some(thermo));
        assert_eq!(gear.active_slot, Some(ActiveHandSlot::Belt(1)));
        assert_eq!(gear.right_hand, Some(flask));
        assert!(gear.inventory.contains(&thermo));
    }

    #[test]
    fn craft_repellent_when_belt_full_prefers_active_non_light_slot() {
        let mut gear = PlayerGear::default();
        let e0 = Entity::from_raw_u32(10).unwrap();
        let e1 = Entity::from_raw_u32(11).unwrap();
        let e2 = Entity::from_raw_u32(12).unwrap();
        let e3 = Entity::from_raw_u32(13).unwrap();
        let flask = Entity::from_raw_u32(99).unwrap();
        gear.belt = [Some(e0), Some(e1), Some(e2), Some(e3)];
        gear.active_slot = Some(ActiveHandSlot::Belt(2));
        gear.sync_legacy_mirrors();

        let (stowed, despawn) =
            place_crafted_repellent_in_gear(&mut gear, flask, None, [true, false, false, false]);
        assert_eq!(stowed, Some(e2));
        assert_eq!(despawn, None);
        assert_eq!(gear.belt[2], Some(flask));
        assert_eq!(gear.backpack[0], Some(e2));
        assert_eq!(gear.active_slot, Some(ActiveHandSlot::Belt(2)));
    }

    #[test]
    fn craft_repellent_replaces_existing_flask_in_place() {
        let mut gear = PlayerGear::default();
        let old_flask = Entity::from_raw_u32(20).unwrap();
        let new_flask = Entity::from_raw_u32(21).unwrap();
        gear.belt[3] = Some(old_flask);
        gear.active_slot = Some(ActiveHandSlot::Belt(3));
        gear.sync_legacy_mirrors();

        let (stowed, despawn) = place_crafted_repellent_in_gear(
            &mut gear,
            new_flask,
            Some(FlaskSlot::Belt(3)),
            [false, false, false, false],
        );
        assert_eq!(stowed, None);
        assert_eq!(despawn, None);
        assert_eq!(gear.belt[3], Some(new_flask));
        assert_eq!(gear.active_slot, Some(ActiveHandSlot::Belt(3)));
        assert_eq!(gear.right_hand, Some(new_flask));
    }

    #[test]
    fn handle_craft_repellent_deducts_ups_burst_and_blocks_under_15_percent() {
        use unnoise_core::weather::{VanPowerMode, VanUpsTier};
        use unreplicon_core::ownership::OwnerId;

        let mut app = App::new();
        app.init_resource::<GearSpawnerRegistry>();
        app.insert_resource(VanPowerState {
            mode: VanPowerMode::OnUpsBattery,
            tier: VanUpsTier::ChargerShed,
            ups_charge: 0.30,
            ..Default::default()
        });
        app.add_message::<RequestCraftRepellent>();
        app.add_message::<WeatherEventSignal>();
        app.add_message::<ToClients<ReplicatedSoundEvent>>();
        app.add_systems(Update, handle_craft_repellent_request);

        app.world_mut().spawn(RepellentCraftTracker::new(2));
        let player = app
            .world_mut()
            .spawn((
                PlayerGear::default(),
                Owner(OwnerId::Client(Entity::from_raw_u32(1).unwrap())),
            ))
            .id();

        // First craft at 0.30 UPS succeeds and deducts 0.18 -> 0.12 (CriticalReserve).
        app.world_mut().write_message(RequestCraftRepellent {
            ghost_type: uninvestigation_core::ghost::GhostType::BeanSidhe,
            player_entity: player,
        });
        app.update();
        {
            let vp = app.world().resource::<VanPowerState>();
            assert!((vp.ups_charge - 0.12).abs() < 1e-4);
            assert_eq!(vp.tier, VanUpsTier::CriticalReserve);
        }
        assert_eq!(
            app.world()
                .get::<PlayerGear>(player)
                .unwrap()
                .belt
                .iter()
                .flatten()
                .count(),
            1
        );

        // Empty the crafted flask (simulating field use) so the second craft requires fresh synthesis.
        let flask_ent = app.world().get::<PlayerGear>(player).unwrap().belt[0].unwrap();
        app.world_mut()
            .get_mut::<RepellentFlask>(flask_ent)
            .unwrap()
            .qty = 0;

        // Second craft at 0.12 UPS (< 0.15) is blocked and emits RepellentUpsLockedOut.
        app.world_mut().write_message(RequestCraftRepellent {
            ghost_type: uninvestigation_core::ghost::GhostType::BeanSidhe,
            player_entity: player,
        });
        app.update();
        let vp = app.world().resource::<VanPowerState>();
        assert!((vp.ups_charge - 0.12).abs() < 1e-4);
        assert!(
            vp.pending_signals
                .contains(&WeatherEventSignal::RepellentUpsLockedOut),
            "RepellentUpsLockedOut must always be queued in pending_signals for MP broadcast"
        );
        let signals = app.world().resource::<Messages<WeatherEventSignal>>();
        let mut reader = signals.get_cursor();
        let list: Vec<_> = reader.read(signals).copied().collect();
        assert!(list.contains(&WeatherEventSignal::RepellentUpsLockedOut));
    }

    #[test]
    fn battery_drain_applies_emi_parasitic_multiplier_and_tutorial_mercy() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs(10));
        app.insert_resource(time);
        app.insert_resource(CurrentDifficulty(Difficulty::StandardChallenge));
        app.add_systems(Update, system_battery_drain);

        let calm_cam = app
            .world_mut()
            .spawn((
                GearKind::Videocam,
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                Toggleable { is_on: true },
                Electronic {
                    glitch_intensity: 0.1, // <= 0.25 -> no EMI penalty
                    ..Default::default()
                },
            ))
            .id();
        let glitch_cam = app
            .world_mut()
            .spawn((
                GearKind::Videocam,
                Battery {
                    level: 1.0,
                    drain_rate: 0.0,
                },
                Toggleable { is_on: true },
                Electronic {
                    glitch_intensity: 0.8, // > 0.25 -> 1.0 + 2.5 * 0.8 = 3.0x drain
                    ..Default::default()
                },
            ))
            .id();

        app.update();

        let calm_drop = 1.0 - app.world().get::<Battery>(calm_cam).unwrap().level;
        let glitch_drop = 1.0 - app.world().get::<Battery>(glitch_cam).unwrap().level;
        assert!((calm_drop - 10.0 / 360.0).abs() < 1e-4);
        assert!(
            (glitch_drop - 3.0 * calm_drop).abs() < 1e-4,
            "expected 3.0x EMI drain at glitch_intensity=0.8, got ratio {}",
            glitch_drop / calm_drop
        );

        // TutorialChapter1 halves drain rate (0.5x mercy).
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter1));
        app.world_mut().get_mut::<Battery>(calm_cam).unwrap().level = 1.0;
        app.update();
        let tut_drop = 1.0 - app.world().get::<Battery>(calm_cam).unwrap().level;
        assert!(
            (tut_drop - 0.5 * (10.0 / 360.0)).abs() < 1e-4,
            "expected 0.5x tutorial mercy on TutorialChapter1"
        );
    }

    #[test]
    fn battery_depletion_clears_flashlight_status_to_off() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs_f32(10.0));
        app.insert_resource(time);
        app.add_systems(Update, system_battery_drain);

        let e = app
            .world_mut()
            .spawn((
                Battery {
                    level: 0.001,
                    drain_rate: DRAIN_RATE_FLASHLIGHT_HIGH,
                },
                Toggleable { is_on: true },
                GearKind::Flashlight,
                Flashlight {
                    status: FlashlightStatus::High,
                },
            ))
            .id();

        app.update();

        assert_eq!(app.world().get::<Battery>(e).unwrap().level, 0.0);
        assert!(!app.world().get::<Toggleable>(e).unwrap().is_on);
        assert_eq!(
            app.world().get::<Flashlight>(e).unwrap().status,
            FlashlightStatus::Off
        );
    }
}
