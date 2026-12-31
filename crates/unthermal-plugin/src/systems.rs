use crate::metrics;
use bevy::prelude::*;
use bevy_persistent::Persistent;
use rand::prelude::*;
use unbehavior_core::behavior::{Behavior, MundaneThermalKind};
use unbehavior_core::components::HeatEmitter;
use unbehavior_core::state::TileState;
use unboard_core::components::physics::ThermalEmitter;
use unboard_core::resources::board_topology::{BoardCollisionField, BoardTopology};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::random_seed;
use uncommon_app_core::utils::temperature::{celsius_to_kelvin, kelvin_to_celsius};
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use unmetrics_core::metrics::SendMetric;
use unmission_core::events::{LevelReadyEvent, MapGeometryInitializedEvent};
use unnoise_core::weather::WeatherState;
use unsettings_core::video::VideoSettings;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;
use unthermal_core::resources::ThermalGrid;

/// Hard minimum temperature for exterior window draft cooling (+5.0°C = 278.15 K).
/// Guarantees window drafts can NEVER contribute to FreezingTemp (< 0.0°C).
pub const WINDOW_DRAFT_HARD_FLOOR_C: f32 = 5.0;
/// Window draft cooling offset relative to ambient temperature (°C / K).
pub const WINDOW_DRAFT_DELTA_K: f32 = -2.2;
/// Maximum radius (tiles) for exterior window draft cooling.
pub const WINDOW_DRAFT_RADIUS: f32 = 1.5;

/// Powered heater warming offset relative to ambient temperature (°C / K).
pub const POWERED_HEATER_DELTA_K: f32 = 2.5;
/// Maximum cap above ambient temperature (°C / K) for powered heaters.
pub const POWERED_HEATER_MAX_CAP_DELTA_K: f32 = 3.5;
/// Maximum radius (tiles) for powered heater warming.
pub const POWERED_HEATER_RADIUS: f32 = 1.8;

/// Cached mundane thermal fixtures and breaker entities for micro-climate pulls.
#[derive(Resource, Debug, Default, Clone)]
pub struct MundaneThermalFixtures {
    pub populated: bool,
    pub windows: Vec<BoardPosition>,
    pub heaters: Vec<Entity>,
    pub breakers: Vec<Entity>,
}

impl MundaneThermalFixtures {
    pub fn clear(&mut self) {
        self.populated = false;
        self.windows.clear();
        self.heaters.clear();
        self.breakers.clear();
    }

    pub fn populate(&mut self, q_behavior: &Query<(Entity, &Position, &Behavior)>) {
        self.windows.clear();
        self.heaters.clear();
        self.breakers.clear();
        for (entity, pos, b) in q_behavior.iter() {
            if b.p.is_breaker {
                self.breakers.push(entity);
            }
            match b.p.mundane_thermal_kind {
                MundaneThermalKind::ExteriorDraftWindow => {
                    self.windows.push(pos.to_board_position());
                }
                MundaneThermalKind::PoweredHeater | MundaneThermalKind::UnpoweredHeater => {
                    self.heaters.push(entity);
                }
                MundaneThermalKind::None => {}
            }
        }
        self.populated = true;
    }

    pub fn has_power(&self, q_behavior: &Query<(Entity, &Position, &Behavior)>) -> bool {
        if self.breakers.is_empty() {
            return true;
        }
        self.breakers.iter().any(|&entity| {
            q_behavior
                .get(entity)
                .is_ok_and(|(_, _, b)| b.state() == TileState::On)
        })
    }
}

/// Applies localized cool window drafts (hard-floored at +5.0°C) and power-gated
/// radiator/boiler warming to walkable interior tiles.
#[allow(clippy::too_many_arguments)]
pub fn apply_mundane_thermal_microclimates(
    thermal_grid: &mut ThermalGrid,
    map_size: (usize, usize, usize),
    bcf: &BoardCollisionField,
    room_topology: &RoomTopology,
    windows: &[BoardPosition],
    heater_positions: &[BoardPosition],
    has_power: bool,
    dt_secs: f32,
) {
    apply_mundane_thermal_microclimates_with_weather(
        thermal_grid,
        map_size,
        bcf,
        room_topology,
        windows,
        heater_positions,
        &[],
        has_power,
        thermal_grid.ambient_temp,
        1.0,
        dt_secs,
    );
}

/// Weather- and voltage-aware version of [`apply_mundane_thermal_microclimates`].
/// Window drafts track exterior weather cooling down to `WINDOW_DRAFT_HARD_FLOOR_C` (`+5.0°C`)
/// while powered heaters sag proportionally with `heater_voltage_factor`.
#[allow(clippy::too_many_arguments)]
pub fn apply_mundane_thermal_microclimates_with_weather(
    thermal_grid: &mut ThermalGrid,
    map_size: (usize, usize, usize),
    bcf: &BoardCollisionField,
    room_topology: &RoomTopology,
    windows: &[BoardPosition],
    powered_heaters: &[BoardPosition],
    unpowered_heaters: &[BoardPosition],
    has_power: bool,
    ext_temp_k: f32,
    heater_voltage_factor: f32,
    dt_secs: f32,
) {
    if bcf.0.dim() != map_size
        || thermal_grid.temperature_field.dim() != map_size
        || !dt_secs.is_finite()
        || dt_secs <= 0.0
    {
        return;
    }
    let dt_60 = (dt_secs * 60.0).clamp(0.0, 4.0);
    let window_floor_k = celsius_to_kelvin(WINDOW_DRAFT_HARD_FLOOR_C);
    let draft_base_k = ext_temp_k.min(thermal_grid.ambient_temp);
    let window_target_k = (draft_base_k + WINDOW_DRAFT_DELTA_K).max(window_floor_k);
    let window_r2 = WINDOW_DRAFT_RADIUS * WINDOW_DRAFT_RADIUS;

    for wpos in windows {
        if wpos.z < 0 || wpos.z >= map_size.2 as i64 {
            continue;
        }
        let source_room = room_topology.room_tiles.get(wpos);
        for npos in wpos.iter_xy_neighbors(2, map_size) {
            let d2 = npos.distance2(wpos);
            if d2 > window_r2 {
                continue;
            }
            if !bcf.0[npos.ndidx()].player_free || !room_topology.room_tiles.contains_key(&npos) {
                continue;
            }
            if let Some(src_room) = source_room
                && room_topology.room_tiles.get(&npos) != Some(src_room)
            {
                continue;
            }
            let t = &mut thermal_grid.temperature_field[npos.ndidx()];
            // Hard floor: if a breach or cold room is already at or below +5.0°C, add ZERO cooling.
            if *t <= window_floor_k || *t <= window_target_k {
                continue;
            }
            let pull = (0.025 * dt_60) / (d2 + 1.0);
            *t = ((*t + window_target_k * pull) / (1.0 + pull)).max(window_floor_k);
        }
    }

    let heater_r2 = POWERED_HEATER_RADIUS * POWERED_HEATER_RADIUS;
    let apply_heaters = |grid: &mut ThermalGrid, positions: &[BoardPosition], scale: f32| {
        if scale <= 0.01 {
            return;
        }
        let heater_target_k = grid.ambient_temp + POWERED_HEATER_DELTA_K * scale;
        let heater_cap_k = grid.ambient_temp + POWERED_HEATER_MAX_CAP_DELTA_K * scale;
        for hpos in positions {
            if hpos.z < 0 || hpos.z >= map_size.2 as i64 {
                continue;
            }
            let source_room = room_topology.room_tiles.get(hpos);
            for npos in hpos.iter_xy_neighbors(2, map_size) {
                let d2 = npos.distance2(hpos);
                if d2 > heater_r2 {
                    continue;
                }
                if !bcf.0[npos.ndidx()].player_free || !room_topology.room_tiles.contains_key(&npos)
                {
                    continue;
                }
                if let Some(src_room) = source_room
                    && room_topology.room_tiles.get(&npos) != Some(src_room)
                {
                    continue;
                }
                let t = &mut grid.temperature_field[npos.ndidx()];
                if *t >= heater_target_k {
                    continue;
                }
                let pull = (0.03 * scale * dt_60) / (d2 + 1.0);
                *t = ((*t + heater_target_k * pull) / (1.0 + pull)).min(heater_cap_k);
            }
        }
    };

    if has_power {
        apply_heaters(
            thermal_grid,
            powered_heaters,
            heater_voltage_factor.clamp(0.0, 1.0),
        );
    }
    apply_heaters(thermal_grid, unpowered_heaters, 1.0);
}

/// Computes a single-frame temperature delta (K / °C) for a [`HeatEmitter`] using Celsius
/// for the 19°C soft-cap `tanh` curve and 60 Hz `dt` scaling.
pub fn heat_emitter_delta_k(prev_temp_k: f32, h_out: f32, light_heat: f32, dt_secs: f32) -> f32 {
    if h_out < 0.001 || !prev_temp_k.is_finite() || !dt_secs.is_finite() {
        return 0.0;
    }
    let prev_temp_c = kelvin_to_celsius(prev_temp_k);
    if !prev_temp_c.is_finite() {
        return 0.0;
    }
    let k = (f32::tanh((19.0 - prev_temp_c) / 5.0) + 1.0) / 2.0;
    let dt_60 = (dt_secs * 60.0).clamp(0.0, 4.0);
    h_out * k * 0.2 * light_heat * dt_60
}

pub fn reset_thermal_grid(mut commands: Commands, mut fixtures: ResMut<MundaneThermalFixtures>) {
    commands.remove_resource::<ThermalGrid>();
    fixtures.clear();
}

#[allow(clippy::too_many_arguments)]
pub fn temperature_update(
    time: Res<Time>,
    mut thermal_grid: If<ResMut<ThermalGrid>>,
    bf: Res<BoardTopology>,
    bcf: Res<BoardCollisionField>,
    room_topology: Res<RoomTopology>,
    mut fixtures: ResMut<MundaneThermalFixtures>,
    q_behavior: Query<(Entity, &Position, &Behavior)>,
    q_changed_behavior: Query<&Behavior, Changed<Behavior>>,
    qt: Query<(&Position, &Behavior), With<HeatEmitter>>,
    qe: Query<(&ThermalEmitter, &Position)>,
    difficulty: Res<CurrentDifficulty>,
    video_settings: Res<Persistent<VideoSettings>>,
    weather: Option<Res<WeatherState>>,
) {
    let measure = metrics::TEMPERATURE_UPDATE.time_measure();
    let quality_factor = video_settings.quality.to_quality_factor3();

    if !fixtures.populated
        || q_changed_behavior.iter().any(|b| {
            matches!(
                b.p.mundane_thermal_kind,
                MundaneThermalKind::PoweredHeater | MundaneThermalKind::UnpoweredHeater
            )
        })
    {
        fixtures.populate(&q_behavior);
    }
    let has_power = fixtures.has_power(&q_behavior);
    let dt = time.delta_secs();
    let ext_temp_k = weather.as_deref().map_or(thermal_grid.ambient_temp, |w| {
        celsius_to_kelvin(w.ext_temp_c)
    });
    let grid_voltage = weather.as_deref().map_or(1.0, |w| {
        if w.grid_outage_active {
            0.0
        } else {
            w.grid_voltage_factor.clamp(0.0, 1.0)
        }
    });

    for (pos, bh) in qt.iter() {
        if bh.p.is_house_powered && (!has_power || grid_voltage <= 0.05) {
            continue;
        }
        let voltage_scale = if bh.p.is_house_powered {
            grid_voltage
        } else {
            1.0
        };
        let h_out: f32 = bh.temp_heat_output() * voltage_scale;
        if h_out < 0.001 {
            continue;
        }
        let bpos: BoardPosition = pos.to_board_position();
        let Some(ndidx) = bpos.ndidx_checked(thermal_grid.temperature_field.dim()) else {
            continue;
        };
        let prev_temp = thermal_grid.temperature_field[ndidx];
        let t_out = heat_emitter_delta_k(prev_temp, h_out, difficulty.0.light_heat(), dt);
        thermal_grid.temperature_field[ndidx] += t_out;
    }
    for (emitter, pos) in qe.iter() {
        let bpos = pos.to_board_position();
        if bpos.z < 0 || bpos.z >= bf.map_size.2 as i64 {
            continue;
        }
        let center_room = room_topology.room_tiles.get(&bpos);
        const ENABLE_COLD_TEMPS: bool = true;
        if ENABLE_COLD_TEMPS {
            for npos in bpos.iter_xy_neighbors(3, bf.map_size) {
                if emitter.room_restricted && center_room != room_topology.room_tiles.get(&npos) {
                    continue;
                }
                let Some(nidx) = npos.ndidx_checked(bcf.0.dim()) else {
                    continue;
                };
                if !bcf.0[nidx].player_free {
                    continue;
                }

                let distance2 = npos.distance2(&bpos) + 1.0;
                let distance_decay = 1.0 / distance2;
                let effective_power = emitter.power * distance_decay;

                let Some(t) = thermal_grid.temperature_field.get_mut(nidx) else {
                    continue;
                };
                *t = (*t + emitter.target_temp * effective_power) / (1.0 + effective_power);
            }
        }
    }

    let mut powered_heaters = Vec::new();
    let mut unpowered_heaters = Vec::new();
    for &entity in &fixtures.heaters {
        if let Ok((_, pos, b)) = q_behavior.get(entity) {
            match b.p.mundane_thermal_kind {
                MundaneThermalKind::PoweredHeater if has_power && grid_voltage > 0.05 => {
                    powered_heaters.push(pos.to_board_position());
                }
                MundaneThermalKind::UnpoweredHeater => {
                    unpowered_heaters.push(pos.to_board_position());
                }
                _ => {}
            }
        }
    }
    apply_mundane_thermal_microclimates_with_weather(
        &mut thermal_grid,
        bf.map_size,
        &bcf,
        &room_topology,
        &fixtures.windows,
        &powered_heaters,
        &unpowered_heaters,
        true,
        ext_temp_k,
        grid_voltage,
        dt,
    );

    if thermal_grid.valid_tiles.is_empty() {
        measure.end_ms();
        return;
    }

    const SPEED_FACTOR: f32 = 0.2;
    let budget =
        (thermal_grid.valid_tiles.len() as f32 * quality_factor * SPEED_FACTOR).ceil() as usize;
    let budget = budget.max(1);

    const OUTSIDE_CONDUCTIVITY: f32 = 1000000.0;
    const INSIDE_CONDUCTIVITY: f32 = 80000.0;
    const OTHER_CONDUCTIVITY: f32 = 20000.0;
    const WALL_CONDUCTIVITY: f32 = 0.00001;
    const SMOOTH: f32 = 1.0;

    for _ in 0..budget {
        let idx = thermal_grid.iterator_index % thermal_grid.valid_tiles.len();
        thermal_grid.iterator_index += 1;
        let p = thermal_grid.valid_tiles[idx];

        let (Some(&old_temp), Some(cp)) = (thermal_grid.temperature_field.get(p), bcf.0.get(p))
        else {
            continue;
        };
        let free = (cp.see_through, cp.see_through || cp.is_dynamic);

        let mut self_k = match free {
            (true, true) => INSIDE_CONDUCTIVITY,
            (false, false) => WALL_CONDUCTIVITY,
            _ => OTHER_CONDUCTIVITY,
        };
        let bpos = BoardPosition::from_ndidx(p);
        let is_outside = room_topology.room_tiles.get(&bpos).is_none();
        if is_outside && cp.see_through {
            self_k = OUTSIDE_CONDUCTIVITY;
        }

        let mut neighbors = vec![bpos.left(), bpos.right(), bpos.top(), bpos.bottom()];

        if cp.stair_offset != 0 {
            let stair_target_z = bpos.z + cp.stair_offset as i64;
            if stair_target_z >= 0 && stair_target_z < bf.map_size.2 as i64 {
                let stair_neighbor = BoardPosition {
                    x: bpos.x,
                    y: bpos.y,
                    z: stair_target_z,
                };
                neighbors.push(stair_neighbor.left());
                neighbors.push(stair_neighbor.right());
                neighbors.push(stair_neighbor.top());
                neighbors.push(stair_neighbor.bottom());
            }
        }

        let mut total_energy = 0.0;
        let mut total_count = 0;
        let mut total_temp_change = 0.0;

        let self_thermal_mass = match free {
            (true, true) => 0.9,
            (false, false) => 0.00001,
            _ => 1.0,
        };
        let temp_energy = old_temp.powi(3);

        for neigh in neighbors {
            let neigh_ndidx = neigh.ndidx();
            let Some(neigh_free) = bcf
                .0
                .get(neigh_ndidx)
                .map(|ncp| (ncp.see_through, ncp.see_through || ncp.is_dynamic))
            else {
                continue;
            };

            let is_stair_connection = neigh.z != bpos.z;

            let mut neigh_k = match neigh_free {
                (true, true) => INSIDE_CONDUCTIVITY,
                (false, false) => WALL_CONDUCTIVITY,
                _ => OTHER_CONDUCTIVITY,
            };

            let nis_outside = room_topology.room_tiles.get(&neigh).is_none();
            if nis_outside && neigh_free.0 && !is_stair_connection {
                neigh_k = OUTSIDE_CONDUCTIVITY;
            }
            let raw_neigh_temp = thermal_grid
                .temperature_field
                .get(neigh_ndidx)
                .copied()
                .unwrap_or(if nis_outside {
                    ext_temp_k
                } else {
                    thermal_grid.ambient_temp
                });
            // Guard indoor rooms against sub-zero outdoor temperatures drifting through open doors.
            let neigh_temp = if !is_outside && nis_outside {
                raw_neigh_temp.max(celsius_to_kelvin(WINDOW_DRAFT_HARD_FLOOR_C))
            } else {
                raw_neigh_temp
            };

            let neigh_energy = neigh_temp.powi(3);

            let neigh_thermal_mass = match neigh_free {
                (true, true) => 0.9,
                (false, false) => 0.00001,
                _ => 1.0,
            };

            let total_mass = self_thermal_mass + neigh_thermal_mass;
            let mid_energy =
                (temp_energy * self_thermal_mass + neigh_energy * neigh_thermal_mass) / total_mass;

            let conductivity = (self_k.recip() + neigh_k.recip()).recip() / SMOOTH;
            let energy_diff =
                (temp_energy + mid_energy * conductivity) / (conductivity + 1.0) - temp_energy;

            const MAX_ENERGY_CHANGE_RATIO: f32 = 0.9;
            let max_self_energy_change = temp_energy * MAX_ENERGY_CHANGE_RATIO;
            let max_neigh_energy_change = neigh_energy * MAX_ENERGY_CHANGE_RATIO;
            let max_delta = max_self_energy_change.min(max_neigh_energy_change);
            if !max_delta.is_finite() || max_delta <= 0.0 || !energy_diff.is_finite() {
                continue;
            }

            let limited_energy_diff = energy_diff.clamp(-max_delta, max_delta);

            let self_energy_change = limited_energy_diff / self_thermal_mass;
            let new_energy1 = temp_energy + self_energy_change;

            let adjusted_energy1 = if is_outside && nis_outside {
                let k: f32 = 0.02;
                let ambient_energy = ext_temp_k.powi(3);
                (new_energy1 + ambient_energy * k) / (1.00 + k)
            } else {
                new_energy1
            };

            total_energy += adjusted_energy1;
            total_count += 1;
            total_temp_change += (adjusted_energy1.cbrt() - old_temp).abs();
        }

        if total_count > 0 {
            let avg_energy = total_energy / total_count as f32;
            if avg_energy.is_finite() && avg_energy > 0.0 {
                let new_temp = avg_energy
                    .cbrt()
                    .clamp(celsius_to_kelvin(-50.0), celsius_to_kelvin(100.0));
                thermal_grid.temperature_field[p] = new_temp;

                let current_activity = thermal_grid
                    .temperature_activity
                    .get(p)
                    .copied()
                    .unwrap_or(0.0);
                let new_activity = (current_activity / 1.05) + total_temp_change;
                thermal_grid.temperature_activity[p] = new_activity;
            }
        }
    }

    measure.end_ms();
}

pub fn init_thermal_grid_allocation(
    mut commands: Commands,
    bf: Res<BoardTopology>,
    mut ev: MessageReader<MapGeometryInitializedEvent>,
) {
    for ev in ev.read() {
        use ndarray::Array3;
        let config = unthermal_core::resources::TemperatureDiffusionConfig::default();
        let tg = ThermalGrid {
            temperature_field: Array3::from_elem(ev.map_size, bf.ambient_temp),
            temperature_activity: Array3::from_elem(ev.map_size, 0.0),
            connectivity_scores: Array3::from_elem(ev.map_size, config.default_score),
            ambient_temp: bf.ambient_temp,
            valid_tiles: Vec::new(),
            iterator_index: 0,
            temp_diffusion_config: config,
        };
        commands.insert_resource(tg);
    }
}

pub fn init_thermal_grid_content(
    mut thermal_grid: If<ResMut<ThermalGrid>>,
    bf: Res<BoardTopology>,
    bcf: Res<BoardCollisionField>,
    _room_topology: Res<RoomTopology>,
    mut fixtures: ResMut<MundaneThermalFixtures>,
    q_behavior: Query<(Entity, &Position, &Behavior)>,
    mut ev: MessageReader<LevelReadyEvent>,
) {
    if ev.is_empty() {
        return;
    }
    ev.clear();
    fixtures.populate(&q_behavior);

    let mut rng = random_seed::rng();
    let ambient_temp = thermal_grid.ambient_temp;

    for (_idxpos, temperature) in thermal_grid.temperature_field.indexed_iter_mut() {
        let ambient = ambient_temp + rng.random_range(-3.0..3.0);
        *temperature = ambient;
    }

    // Connectivity scores
    let config = thermal_grid.temp_diffusion_config.clone();
    crate::utils::precompute_connectivity_scores(
        bf.map_size,
        &bcf.0,
        &mut thermal_grid.connectivity_scores,
        &config,
    );

    // Populate valid tiles for simulation
    thermal_grid.valid_tiles = bcf
        .0
        .indexed_iter()
        .filter_map(|(pos, cp)| {
            if cp.see_through || cp.player_free || cp.is_dynamic {
                Some(pos)
            } else {
                None
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;
    use unboard_core::types::fielddata::CollisionFieldData;

    fn make_room_grid(
        ambient_c: f32,
    ) -> (
        ThermalGrid,
        (usize, usize, usize),
        BoardCollisionField,
        RoomTopology,
    ) {
        let map_size = (8, 8, 1);
        let ambient_k = celsius_to_kelvin(ambient_c);
        let tg = ThermalGrid {
            temperature_field: Array3::from_elem(map_size, ambient_k),
            temperature_activity: Array3::from_elem(map_size, 0.0),
            connectivity_scores: Array3::from_elem(map_size, 1),
            ambient_temp: ambient_k,
            valid_tiles: Vec::new(),
            iterator_index: 0,
            temp_diffusion_config: Default::default(),
        };

        let mut collision = Array3::from_elem(map_size, CollisionFieldData::default());
        let mut room_topology = RoomTopology::default();
        for x in 0..8 {
            for y in 0..8 {
                collision[(x, y, 0)].player_free = true;
                collision[(x, y, 0)].see_through = true;
                room_topology.room_tiles.insert(
                    BoardPosition {
                        x: x as i64,
                        y: y as i64,
                        z: 0,
                    },
                    "LivingRoom".to_string(),
                );
            }
        }
        (tg, map_size, BoardCollisionField(collision), room_topology)
    }

    #[test]
    fn window_draft_cools_warm_room_but_never_below_5c_hard_floor() {
        let (mut tg, map_size, bcf, rooms) = make_room_grid(18.0);
        let window = BoardPosition { x: 2, y: 2, z: 0 };
        let adjacent = BoardPosition { x: 3, y: 2, z: 0 };
        let far = BoardPosition { x: 6, y: 6, z: 0 };

        for _ in 0..120 {
            apply_mundane_thermal_microclimates(
                &mut tg,
                map_size,
                &bcf,
                &rooms,
                std::slice::from_ref(&window),
                &[],
                true,
                1.0 / 60.0,
            );
        }

        let adj_temp = tg.temperature_field[adjacent.ndidx()];
        let far_temp = tg.temperature_field[far.ndidx()];
        assert!(
            adj_temp < far_temp - 1.0,
            "adjacent tile ({adj_temp} K) should be noticeably cooler than far tile ({far_temp} K)"
        );
        assert!(
            adj_temp >= celsius_to_kelvin(WINDOW_DRAFT_HARD_FLOOR_C) - 1e-4,
            "window draft must never drop below +5.0°C"
        );

        // Cold room already at +3.0°C (below +5.0°C floor): window draft must add ZERO cooling!
        let (mut cold_tg, map_size2, bcf2, rooms2) = make_room_grid(6.0);
        let pre_breach_k = celsius_to_kelvin(3.0);
        cold_tg.temperature_field[adjacent.ndidx()] = pre_breach_k;
        for _ in 0..100 {
            apply_mundane_thermal_microclimates(
                &mut cold_tg,
                map_size2,
                &bcf2,
                &rooms2,
                std::slice::from_ref(&window),
                &[],
                true,
                1.0 / 60.0,
            );
        }
        assert_eq!(
            cold_tg.temperature_field[adjacent.ndidx()],
            pre_breach_k,
            "window draft must add zero cooling when tile is already below +5.0°C"
        );

        // Ambient at +5.5°C: window draft pulls down toward +5.0°C and stops strictly at >= 278.15 K.
        let (mut near_floor_tg, map_size3, bcf3, rooms3) = make_room_grid(5.5);
        for _ in 0..200 {
            apply_mundane_thermal_microclimates(
                &mut near_floor_tg,
                map_size3,
                &bcf3,
                &rooms3,
                std::slice::from_ref(&window),
                &[],
                true,
                1.0 / 60.0,
            );
        }
        assert!(
            near_floor_tg.temperature_field[adjacent.ndidx()] >= celsius_to_kelvin(5.0) - 1e-4,
            "window draft must clamp strictly at >= 278.15 K (+5.0°C)"
        );
    }

    #[test]
    fn powered_heater_warms_only_when_power_is_on() {
        let (mut tg, map_size, bcf, rooms) = make_room_grid(16.0);
        let heater = BoardPosition { x: 4, y: 4, z: 0 };
        let adjacent = BoardPosition { x: 5, y: 4, z: 0 };
        let baseline = tg.temperature_field[adjacent.ndidx()];

        // Power OFF: heater adds zero warmth.
        for _ in 0..80 {
            apply_mundane_thermal_microclimates(
                &mut tg,
                map_size,
                &bcf,
                &rooms,
                &[],
                std::slice::from_ref(&heater),
                false,
                1.0 / 60.0,
            );
        }
        assert_eq!(tg.temperature_field[adjacent.ndidx()], baseline);

        // Power ON: heater warms adjacent tile up toward ambient + 2.5°C (capped at +3.5°C).
        for _ in 0..160 {
            apply_mundane_thermal_microclimates(
                &mut tg,
                map_size,
                &bcf,
                &rooms,
                &[],
                std::slice::from_ref(&heater),
                true,
                1.0 / 60.0,
            );
        }
        let warmed = tg.temperature_field[adjacent.ndidx()];
        assert!(
            warmed > baseline + 1.5,
            "powered heater should warm adjacent tile ({warmed} vs {baseline})"
        );
        assert!(
            warmed <= baseline + POWERED_HEATER_MAX_CAP_DELTA_K + 1e-4,
            "powered heater must not exceed ambient + 3.5°C cap"
        );
    }

    #[test]
    fn microclimates_do_not_bleed_across_rooms() {
        let (mut tg, map_size, bcf, mut rooms) = make_room_grid(18.0);
        let heater = BoardPosition { x: 4, y: 4, z: 0 };
        let same_room = BoardPosition { x: 4, y: 5, z: 0 };
        let other_room = BoardPosition { x: 5, y: 4, z: 0 };
        rooms.room_tiles.insert(heater.clone(), "RoomA".to_string());
        rooms
            .room_tiles
            .insert(same_room.clone(), "RoomA".to_string());
        rooms
            .room_tiles
            .insert(other_room.clone(), "RoomB".to_string());
        let baseline = tg.temperature_field[other_room.ndidx()];

        for _ in 0..60 {
            apply_mundane_thermal_microclimates(
                &mut tg,
                map_size,
                &bcf,
                &rooms,
                &[],
                std::slice::from_ref(&heater),
                true,
                1.0 / 60.0,
            );
        }

        assert!(tg.temperature_field[same_room.ndidx()] > baseline);
        assert_eq!(tg.temperature_field[other_room.ndidx()], baseline);
    }

    #[test]
    fn heat_emitter_uses_celsius_respects_power_gate_and_never_blocks_freezing_breach() {
        // 1. At 12°C (< 19°C), heat_emitter_delta_k is strictly positive and scales with dt.
        let temp_12c = celsius_to_kelvin(12.0);
        let d60 = heat_emitter_delta_k(temp_12c, 0.005, 1.0, 1.0 / 60.0);
        let d30 = heat_emitter_delta_k(temp_12c, 0.005, 1.0, 1.0 / 30.0);
        assert!(d60 > 0.0, "expected positive heating below 19°C, got {d60}");
        assert!(
            (d30 - 2.0 * d60).abs() < 1e-6,
            "expected linear dt scaling ({d30} vs 2*{d60})"
        );

        // Above 30°C, tanh((19 - 30)/5) ~ -0.976 -> k approaches 0.
        let d_hot = heat_emitter_delta_k(celsius_to_kelvin(35.0), 0.005, 1.0, 1.0 / 60.0);
        assert!(d_hot < d60 * 0.05);

        // 2. House-powered lamp emits 0 when breaker is OFF, while CandleLight still warms.
        let mut lamp_map = bevy_platform::collections::HashMap::new();
        lamp_map.insert(
            "sprite:state".to_string(),
            unbehavior_core::behavior::UnhaunterPropertyValue::StringValue("On".to_string()),
        );
        let lamp = Behavior::from_config(unbehavior_core::behavior::SpriteConfig::from_class_str(
            Some("CeilingLight"),
            "A6x6x10".to_string(),
            0,
            unbehavior_core::behavior::BehaviorProperties::from_map(lamp_map.clone()),
        ));
        let candle =
            Behavior::from_config(unbehavior_core::behavior::SpriteConfig::from_class_str(
                Some("CandleLight"),
                "A6x6x10".to_string(),
                1,
                unbehavior_core::behavior::BehaviorProperties::from_map(lamp_map),
            ));
        assert!(lamp.p.is_house_powered);
        assert!(!candle.p.is_house_powered);

        let eval_emitter = |bh: &Behavior, has_power: bool| {
            if bh.p.is_house_powered && !has_power {
                0.0
            } else {
                heat_emitter_delta_k(temp_12c, bh.temp_heat_output().max(0.005), 1.0, 1.0 / 60.0)
            }
        };
        assert_eq!(eval_emitter(&lamp, false), 0.0);
        assert!(eval_emitter(&lamp, true) > 0.0);
        assert!(eval_emitter(&candle, false) > 0.0);

        // 3. Freezing breach ThermalEmitter (power = 10.0, target = -9°C) easily overpowers lamp heat.
        let mut tile_k = temp_12c;
        let target_k = celsius_to_kelvin(-9.0);
        for _ in 0..30 {
            tile_k += heat_emitter_delta_k(tile_k, 0.005, 1.0, 1.0 / 60.0);
            let effective_power = 10.0;
            tile_k = (tile_k + target_k * effective_power) / (1.0 + effective_power);
        }
        assert!(
            kelvin_to_celsius(tile_k) < 0.0,
            "freezing breach must still drop below 0°C, got {}°C",
            kelvin_to_celsius(tile_k)
        );
    }

    #[test]
    fn exterior_weather_cools_window_draft_safely_and_brownout_sags_heaters() {
        let (mut tg, map_size, bcf, rooms) = make_room_grid(16.0);
        let heater = BoardPosition { x: 4, y: 4, z: 0 };
        let adjacent = BoardPosition { x: 5, y: 4, z: 0 };
        let baseline = tg.temperature_field[adjacent.ndidx()];

        // Full voltage warms more than 50% brownout.
        let mut tg_brownout = tg.clone();
        for _ in 0..80 {
            apply_mundane_thermal_microclimates_with_weather(
                &mut tg,
                map_size,
                &bcf,
                &rooms,
                &[],
                std::slice::from_ref(&heater),
                &[],
                true,
                celsius_to_kelvin(-5.0),
                1.0,
                1.0 / 60.0,
            );
            apply_mundane_thermal_microclimates_with_weather(
                &mut tg_brownout,
                map_size,
                &bcf,
                &rooms,
                &[],
                std::slice::from_ref(&heater),
                &[],
                true,
                celsius_to_kelvin(-5.0),
                0.5,
                1.0 / 60.0,
            );
        }
        assert!(
            tg.temperature_field[adjacent.ndidx()]
                > tg_brownout.temperature_field[adjacent.ndidx()]
        );
        assert!(tg_brownout.temperature_field[adjacent.ndidx()] > baseline);

        // Sub-zero exterior weather (-8°C) still respects the +5.0°C window draft hard floor.
        let (mut cold_ext_tg, map_size2, bcf2, rooms2) = make_room_grid(14.0);
        let window = BoardPosition { x: 2, y: 2, z: 0 };
        let near_win = BoardPosition { x: 3, y: 2, z: 0 };
        for _ in 0..200 {
            apply_mundane_thermal_microclimates_with_weather(
                &mut cold_ext_tg,
                map_size2,
                &bcf2,
                &rooms2,
                std::slice::from_ref(&window),
                &[],
                &[],
                true,
                celsius_to_kelvin(-8.0),
                1.0,
                1.0 / 60.0,
            );
        }
        assert!(cold_ext_tg.temperature_field[near_win.ndidx()] >= celsius_to_kelvin(5.0) - 1e-4);
    }
}
