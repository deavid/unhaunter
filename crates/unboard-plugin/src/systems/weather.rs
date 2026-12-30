use bevy::prelude::*;
use bevy_replicon::prelude::{Replicated, SendMode, ToClients};
use unbehavior_core::behavior::{Behavior, MundaneThermalKind};
use unboard_core::resources::board_topology::{
    BoardCollisionField, BoardEntityField, BoardTopology,
};
use unboard_core::resources::roomdb::RoomTopology;
use unboard_core::resources::weather_exposure::TileWeatherExposure;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use unlight_core::resources::light_grid::LightGrid;
use unmission_core::events::LevelReadyEvent;
use unmission_core::types::SimulationState;
use unnoise_core::weather::{
    VanMonitorPowerDemand, VanPowerMode, VanPowerState, VanUpsTier, WeatherEventSignal,
    WeatherState, WeatherThunderArrival,
};
use unplayer_core::components::{PlayerDisconnected, PlayerLeftMission, PlayerSpectating};
use unreplicon_core::components::ReplicatedWeatherAndPower;
use unreplicon_core::messages::{WeatherSignalBroadcast, WeatherThunderBroadcast};
use unreplicon_core::resources::{AuthorityRole, CurrentMapSeed, LocalPlayerRole};
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::orientation::Orientation;
use unspatial_core::position::Position;
use unspatial_core::viewpoint::ActiveViewpoint;
use untruck_core::components::in_truck::InTruck;
use untruck_core::components::truck_tab::TruckTab;
use untruck_core::types::tab::{TabContents, TabState};

fn encode_van_mode(mode: VanPowerMode) -> u8 {
    match mode {
        VanPowerMode::ShoreNormal => 0,
        VanPowerMode::ShoreBrownout => 1,
        VanPowerMode::OnUpsBattery => 2,
    }
}

fn decode_van_mode(code: u8) -> VanPowerMode {
    match code {
        1 => VanPowerMode::ShoreBrownout,
        2 => VanPowerMode::OnUpsBattery,
        _ => VanPowerMode::ShoreNormal,
    }
}

fn encode_van_tier(tier: VanUpsTier) -> u8 {
    match tier {
        VanUpsTier::FullBackup => 0,
        VanUpsTier::ChargerShed => 1,
        VanUpsTier::CriticalReserve => 2,
        VanUpsTier::VanDark => 3,
    }
}

fn decode_van_tier(code: u8) -> VanUpsTier {
    match code {
        1 => VanUpsTier::ChargerShed,
        2 => VanUpsTier::CriticalReserve,
        3 => VanUpsTier::VanDark,
        _ => VanUpsTier::FullBackup,
    }
}

fn snapshot_from_resources(
    weather: &WeatherState,
    van_power: &VanPowerState,
    seq: u64,
) -> ReplicatedWeatherAndPower {
    ReplicatedWeatherAndPower {
        weather_seed: weather.weather_seed,
        elapsed_secs: weather.elapsed_secs,
        surface_wetness: weather.surface_wetness,
        grid_voltage_factor: weather.grid_voltage_factor,
        grid_outage_active: weather.grid_outage_active,
        lightning_flash_lux: weather.lightning_flash_lux,
        lightning_strike_dir: [
            weather.lightning_strike_dir.x,
            weather.lightning_strike_dir.y,
        ],
        sferic_pulse: weather.sferic_pulse,
        thunder_bed_duck: weather.thunder_bed_duck,
        van_mode: encode_van_mode(van_power.mode),
        van_tier: encode_van_tier(van_power.tier),
        van_ups_charge: van_power.ups_charge,
        van_signal_sag_intensity: van_power.signal_sag_intensity,
        van_digital_monitor_active: van_power.digital_monitor_active,
        van_active_charging_items: van_power.active_charging_items,
        seq,
    }
}

/// Computes the outward unit XY normal of an exterior window tile pointing toward `!room_tiles`.
fn outward_window_normal(
    wpos: &BoardPosition,
    behavior: &Behavior,
    room_topology: &RoomTopology,
) -> Vec2 {
    let mut sum = Vec2::ZERO;
    for (dx, dy) in [(-1_i64, 0), (1, 0), (0, -1), (0, 1)] {
        let npos = BoardPosition {
            x: wpos.x + dx,
            y: wpos.y + dy,
            z: wpos.z,
        };
        if !room_topology.room_tiles.contains_key(&npos) {
            sum += Vec2::new(dx as f32, dy as f32);
        }
    }
    if sum.length_squared() > 1e-4 {
        return sum.normalize();
    }
    match behavior.orientation() {
        Orientation::XAxis => Vec2::Y,
        Orientation::YAxis => Vec2::X,
        _ => Vec2::X,
    }
}

/// Initializes `TileWeatherExposure`, `WeatherState`, and `VanPowerState` on `LevelReadyEvent`.
/// Runs in `PostUpdate` so `rebuild_collision_on_level_ready` (including stair room assignment)
/// has already finished updating `BoardCollisionField` and `RoomTopology`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bake_weather_and_init_on_level_ready(
    bf: Res<BoardTopology>,
    bcf: Res<BoardCollisionField>,
    bef: Res<BoardEntityField>,
    room_topology: Res<RoomTopology>,
    q_behavior: Query<(&Position, &Behavior)>,
    difficulty: Option<Res<CurrentDifficulty>>,
    map_seed: Option<Res<CurrentMapSeed>>,
    mut exposure: ResMut<TileWeatherExposure>,
    mut weather_state: ResMut<WeatherState>,
    mut van_power: ResMut<VanPowerState>,
) {
    let mut exterior_windows = Vec::new();
    let mut structural_cover = ndarray::Array3::from_elem(bf.map_size, false);
    for (pos, b) in q_behavior.iter() {
        let bpos = pos.to_board_position();
        if (b.p.is_floor || b.p.is_wall || b.p.is_door)
            && let Some(idx) = bpos.ndidx_checked(bf.map_size)
        {
            structural_cover[idx] = true;
        }
        if b.p.mundane_thermal_kind == MundaneThermalKind::ExteriorDraftWindow {
            let normal = outward_window_normal(&bpos, b, &room_topology);
            exterior_windows.push((bpos, normal));
        }
    }

    exposure.bake(
        &bf,
        &bcf,
        &bef,
        &room_topology,
        exterior_windows,
        Some(&structural_cover),
    );

    let diff = difficulty
        .as_deref()
        .map_or(Difficulty::StandardChallenge, |d| d.0);
    let seed = map_seed.as_deref().map_or(0, |s| s.0);
    *weather_state = WeatherState::from_contract(&bf.map_path, seed, diff);
    van_power.reset();
}

/// Authority-only simulation tick for continuous weather, Van shore/UPS battery state,
/// replicated singleton sync, and `WeatherSignalBroadcast`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tick_weather_and_van_power(
    mut commands: Commands,
    time: Res<Time>,
    mut weather: ResMut<WeatherState>,
    mut van_power: ResMut<VanPowerState>,
    monitor_demand: Res<VanMonitorPowerDemand>,
    local_role: Option<Res<LocalPlayerRole>>,
    q_in_truck: Query<
        (),
        (
            With<InTruck>,
            Without<PlayerDisconnected>,
            Without<PlayerLeftMission>,
            Without<PlayerSpectating>,
        ),
    >,
    q_tabs: Query<&TruckTab>,
    active_vp: Option<Res<ActiveViewpoint>>,
    mut q_rep: Query<&mut ReplicatedWeatherAndPower>,
    mut ev_thunder: MessageWriter<WeatherThunderArrival>,
    mut ev_thunder_broadcast: Option<MessageWriter<ToClients<WeatherThunderBroadcast>>>,
    mut ev_signals: MessageWriter<WeatherEventSignal>,
    mut ev_signal_broadcast: Option<MessageWriter<ToClients<WeatherSignalBroadcast>>>,
    mut rep_seq: Local<u64>,
    mut rep_timer: Local<f32>,
) {
    let dt = time.delta_secs();
    weather.tick(dt);

    // Pure dedicated servers have no local UI tabs/viewpoint; derive demand from
    // `monitor_demand` or conservatively assume active whenever any player is in the Van.
    let in_truck_monitor = if local_role.is_some() {
        let monitor_tab_open = q_tabs.iter().any(|t| {
            t.state == TabState::Selected
                && matches!(
                    t.contents,
                    TabContents::LocationMap | TabContents::CameraFeed
                )
        });
        let remote_active = active_vp
            .as_deref()
            .is_some_and(ActiveViewpoint::is_remote_feed);
        !q_in_truck.is_empty() && (q_tabs.is_empty() || monitor_tab_open || remote_active)
    } else {
        !q_in_truck.is_empty()
    };
    van_power.digital_monitor_active = monitor_demand.digital_monitor_active || in_truck_monitor;

    van_power.tick(weather.grid_voltage_factor, weather.grid_outage_active, dt);

    for arrival in weather.pending_thunder_arrivals.drain(..) {
        ev_thunder.write(arrival);
        if let Some(ref mut writer) = ev_thunder_broadcast {
            writer.write(ToClients {
                mode: SendMode::Broadcast,
                message: WeatherThunderBroadcast {
                    distance_km: arrival.distance_km,
                    azimuth_rad: arrival.azimuth_rad,
                    predictive: arrival.predictive,
                },
            });
        }
    }
    for sig in weather
        .pending_signals
        .drain(..)
        .chain(van_power.pending_signals.drain(..))
    {
        ev_signals.write(sig);
        if let Some(ref mut writer) = ev_signal_broadcast {
            writer.write(ToClients {
                mode: SendMode::Broadcast,
                message: WeatherSignalBroadcast {
                    signal_code: sig.to_code(),
                },
            });
        }
    }

    // Replicate compact authoritative snapshot to clients & late-joiners.
    *rep_timer += dt;
    let high_priority = weather.lightning_flash_lux > 0.0 || weather.sferic_pulse > 0.0;
    if let Ok(mut rep) = q_rep.single_mut() {
        let state_changed = rep.grid_outage_active != weather.grid_outage_active
            || (rep.grid_voltage_factor - weather.grid_voltage_factor).abs() > 0.01
            || (rep.lightning_flash_lux > 0.0) != (weather.lightning_flash_lux > 0.0)
            || (rep.sferic_pulse > 0.0) != (weather.sferic_pulse > 0.0)
            || rep.van_mode != encode_van_mode(van_power.mode)
            || rep.van_tier != encode_van_tier(van_power.tier)
            || rep.weather_seed != weather.weather_seed;
        if state_changed || high_priority || *rep_timer >= 0.25 {
            *rep_timer = 0.0;
            *rep_seq = rep_seq.wrapping_add(1);
            *rep = snapshot_from_resources(&weather, &van_power, *rep_seq);
        }
    } else {
        *rep_timer = 0.0;
        *rep_seq = rep_seq.wrapping_add(1);
        commands.spawn((
            Replicated,
            snapshot_from_resources(&weather, &van_power, *rep_seq),
        ));
    }
}

/// Client-only sync: mirrors the Authority's `ReplicatedWeatherAndPower` snapshot and
/// `WeatherSignalBroadcast` messages into local `WeatherState`, `VanPowerState`, and
/// local `WeatherEventSignal` messages so late-joiners and MP clients stay strictly aligned.
fn sync_weather_and_van_power_client(
    mut weather: ResMut<WeatherState>,
    mut van_power: ResMut<VanPowerState>,
    q_rep: Query<&ReplicatedWeatherAndPower>,
    mut ev_broadcast: MessageReader<WeatherSignalBroadcast>,
    mut ev_thunder_broadcast: MessageReader<WeatherThunderBroadcast>,
    mut ev_thunder: MessageWriter<WeatherThunderArrival>,
    mut ev_signals: MessageWriter<WeatherEventSignal>,
) {
    if let Ok(rep) = q_rep.single() {
        weather.apply_replicated_snapshot(
            rep.elapsed_secs,
            rep.surface_wetness,
            rep.grid_voltage_factor,
            rep.grid_outage_active,
            rep.lightning_flash_lux,
            Vec2::new(rep.lightning_strike_dir[0], rep.lightning_strike_dir[1]),
            rep.sferic_pulse,
            rep.thunder_bed_duck,
        );
        van_power.mode = decode_van_mode(rep.van_mode);
        van_power.tier = decode_van_tier(rep.van_tier);
        van_power.ups_charge = if rep.van_ups_charge.is_finite() {
            rep.van_ups_charge.clamp(0.0, 1.0)
        } else {
            0.0
        };
        van_power.grid_voltage_factor = weather.grid_voltage_factor;
        van_power.grid_outage_active = weather.grid_outage_active;
        van_power.signal_sag_intensity = if rep.van_signal_sag_intensity.is_finite() {
            rep.van_signal_sag_intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        van_power.digital_monitor_active = rep.van_digital_monitor_active;
        van_power.active_charging_items = rep.van_active_charging_items;
    }

    for msg in ev_broadcast.read() {
        if let Some(sig) = WeatherEventSignal::from_code(msg.signal_code) {
            ev_signals.write(sig);
        }
    }
    for msg in ev_thunder_broadcast.read() {
        ev_thunder.write(WeatherThunderArrival {
            distance_km: msg.distance_km,
            azimuth_rad: msg.azimuth_rad,
            predictive: msg.predictive,
        });
    }
}

/// Runs on all peers (both Authority and Client) to copy current `WeatherState` into
/// `LightGrid` and trigger lighting rebuilds when utility voltage/outage shifts.
fn sync_weather_to_light_grid(
    weather: Res<WeatherState>,
    mut light_grid: Option<ResMut<LightGrid>>,
    mut ev_bdr: MessageWriter<unboard_core::events::board_topology_rebuild::BoardTopologyToRebuild>,
    mut last_rebuilt_voltage: Local<Option<f32>>,
) {
    if let Some(ref mut lg) = light_grid {
        let outage_changed = lg.grid_outage_active != weather.grid_outage_active;
        let prev_v = last_rebuilt_voltage.unwrap_or(lg.grid_voltage_factor);
        let voltage_shifted = (weather.grid_voltage_factor - prev_v).abs() >= 0.08
            || (weather.grid_voltage_factor >= 0.99 && prev_v < 0.99);

        lg.grid_voltage_factor = weather.grid_voltage_factor;
        lg.grid_outage_active = weather.grid_outage_active;
        lg.sky_ambient_factor = weather.sky_ambient_factor();
        lg.lightning_flash_lux = weather.lightning_flash_lux;
        lg.lightning_strike_dir = weather.lightning_strike_dir;

        if outage_changed || voltage_shifted {
            *last_rebuilt_voltage = Some(weather.grid_voltage_factor);
            ev_bdr.write(
                unboard_core::events::board_topology_rebuild::BoardTopologyToRebuild {
                    lighting: true,
                    ..default()
                },
            );
        }
    }
}

fn cleanup_weather_on_exit(
    mut commands: Commands,
    authority: Option<Res<AuthorityRole>>,
    q_rep: Query<Entity, With<ReplicatedWeatherAndPower>>,
    mut exposure: ResMut<TileWeatherExposure>,
    mut weather: ResMut<WeatherState>,
    mut van_power: ResMut<VanPowerState>,
    mut monitor_demand: ResMut<VanMonitorPowerDemand>,
) {
    if authority.is_some() {
        for e in q_rep.iter() {
            commands.entity(e).despawn();
        }
    }
    exposure.reset();
    *weather = WeatherState::default();
    van_power.reset();
    monitor_demand.digital_monitor_active = false;
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(OnExit(UIContextState::InGame), cleanup_weather_on_exit)
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            cleanup_weather_on_exit,
        )
        .add_systems(
            PostUpdate,
            bake_weather_and_init_on_level_ready.run_if(on_message::<LevelReadyEvent>),
        )
        .add_systems(
            Update,
            (
                tick_weather_and_van_power.run_if(resource_exists::<AuthorityRole>),
                sync_weather_and_van_power_client.run_if(not(resource_exists::<AuthorityRole>)),
                sync_weather_to_light_grid,
            )
                .chain()
                .run_if(in_state(UIContextState::InGame))
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;
    use unboard_core::types::fielddata::CollisionFieldData;

    #[test]
    fn tick_weather_syncs_light_grid_and_emits_thunder_and_signals() {
        let mut app = App::new();
        app.add_message::<unboard_core::events::board_topology_rebuild::BoardTopologyToRebuild>();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs_f32(0.1));
        app.insert_resource(time);
        app.init_resource::<WeatherState>();
        app.init_resource::<VanPowerState>();
        app.init_resource::<VanMonitorPowerDemand>();
        app.init_resource::<LightGrid>();
        app.add_message::<WeatherThunderArrival>();
        app.add_message::<WeatherEventSignal>();
        app.add_systems(
            Update,
            (tick_weather_and_van_power, sync_weather_to_light_grid).chain(),
        );

        {
            let mut w = app.world_mut().resource_mut::<WeatherState>();
            w.trigger_lightning_strike(0.20, 0.5, false); // thunder in 0.58s
            w.trigger_brownout(20.0, 0.48);
        }

        app.update();

        let lg = app.world().resource::<LightGrid>();
        assert!((lg.grid_voltage_factor - 0.48).abs() < 1e-4);
        assert!(!lg.grid_outage_active);
        assert!(lg.lightning_flash_lux > 0.0);

        let vp = app.world().resource::<VanPowerState>();
        assert_eq!(vp.mode, unnoise_core::weather::VanPowerMode::ShoreBrownout);
        assert!((vp.signal_sag_intensity - 0.52).abs() < 1e-4);

        // Authoritative tick spawns the replicated singleton snapshot.
        let rep_count = app
            .world_mut()
            .query::<&ReplicatedWeatherAndPower>()
            .iter(app.world())
            .count();
        assert_eq!(rep_count, 1);
    }

    #[test]
    fn client_mirrors_replicated_weather_power_and_signal_broadcast() {
        let mut app = App::new();
        app.init_resource::<WeatherState>();
        app.init_resource::<VanPowerState>();
        app.add_message::<WeatherSignalBroadcast>();
        app.add_message::<WeatherThunderBroadcast>();
        app.add_message::<WeatherThunderArrival>();
        app.add_message::<WeatherEventSignal>();
        app.add_systems(Update, sync_weather_and_van_power_client);

        app.world_mut().spawn(ReplicatedWeatherAndPower {
            weather_seed: 123,
            elapsed_secs: 42.0,
            surface_wetness: 0.65,
            grid_voltage_factor: 0.0,
            grid_outage_active: true,
            lightning_flash_lux: 0.5,
            lightning_strike_dir: [0.0, 1.0],
            sferic_pulse: 0.8,
            thunder_bed_duck: 0.6,
            van_mode: 2,
            van_tier: 2,
            van_ups_charge: 0.12,
            van_signal_sag_intensity: 0.0,
            van_digital_monitor_active: true,
            van_active_charging_items: 1,
            seq: 9,
        });
        app.world_mut().write_message(WeatherSignalBroadcast {
            signal_code: WeatherEventSignal::RepellentUpsLockedOut.to_code(),
        });
        app.world_mut().write_message(WeatherThunderBroadcast {
            distance_km: 1.25,
            azimuth_rad: 0.75,
            predictive: false,
        });

        app.update();

        let ws = app.world().resource::<WeatherState>();
        assert!(ws.grid_outage_active);
        assert_eq!(ws.grid_voltage_factor, 0.0);
        assert!((ws.elapsed_secs - 42.0).abs() < 1e-4);

        let vp = app.world().resource::<VanPowerState>();
        assert_eq!(vp.mode, VanPowerMode::OnUpsBattery);
        assert_eq!(vp.tier, VanUpsTier::CriticalReserve);
        assert!((vp.ups_charge - 0.12).abs() < 1e-4);

        let mut reader = app
            .world_mut()
            .resource_mut::<Messages<WeatherEventSignal>>()
            .get_cursor();
        let signals: Vec<_> = reader
            .read(app.world().resource::<Messages<WeatherEventSignal>>())
            .copied()
            .collect();
        assert!(signals.contains(&WeatherEventSignal::RepellentUpsLockedOut));

        let mut thunder_reader = app
            .world_mut()
            .resource_mut::<Messages<WeatherThunderArrival>>()
            .get_cursor();
        let arrivals: Vec<_> = thunder_reader
            .read(app.world().resource::<Messages<WeatherThunderArrival>>())
            .copied()
            .collect();
        assert_eq!(arrivals.len(), 1);
        assert!((arrivals[0].distance_km - 1.25).abs() < 1e-4);
        assert!((arrivals[0].azimuth_rad - 0.75).abs() < 1e-4);
        assert!(!arrivals[0].predictive);
    }

    #[test]
    fn level_ready_bakes_exposure_and_initializes_contract_weather() {
        let mut app = App::new();
        let map_size = (6, 6, 1);
        let mut bf = BoardTopology {
            map_size,
            origin: (0, 0, 0),
            ambient_temp: 288.15,
            floor_z_map: Default::default(),
            z_floor_map: Default::default(),
            floor_mapping: unboard_core::types::floor::FloorLevelMapping {
                floor_to_z: Default::default(),
                z_to_floor: Default::default(),
                floor_display_names: Default::default(),
                ghost_attracting_objects: Default::default(),
                ghost_repelling_objects: Default::default(),
            },
            map_path: "maps/map_house1.tmx".to_string(),
            level_ready_time: 0.0,
            mission_reward_base: 0,
            required_deposit: 0,
        };
        bf.z_floor_map.insert(0, 0);
        let mut bcf =
            BoardCollisionField(Array3::from_elem(map_size, CollisionFieldData::default()));
        bcf.0[(0, 0, 0)].player_free = true;
        bcf.0[(0, 0, 0)].see_through = true;
        let bef = BoardEntityField(Array3::default(map_size));

        app.insert_resource(bf);
        app.insert_resource(bcf);
        app.insert_resource(bef);
        app.init_resource::<RoomTopology>();
        app.insert_resource(CurrentDifficulty(Difficulty::TutorialChapter1));
        app.insert_resource(CurrentMapSeed(999));
        app.init_resource::<TileWeatherExposure>();
        app.init_resource::<WeatherState>();
        app.init_resource::<VanPowerState>();
        app.add_message::<LevelReadyEvent>();
        app.add_systems(
            PostUpdate,
            bake_weather_and_init_on_level_ready.run_if(on_message::<LevelReadyEvent>),
        );

        app.world_mut()
            .write_message(LevelReadyEvent { open_van: false });
        app.update();

        let exposure = app.world().resource::<TileWeatherExposure>();
        assert!(exposure.is_open_sky(0, 0, 0));
        let ws = app.world().resource::<WeatherState>();
        assert_eq!(
            ws.archetype,
            unnoise_core::weather::WeatherArchetype::ClearMoonlit
        );
        assert!(!ws.grid_events_enabled);
    }
}
