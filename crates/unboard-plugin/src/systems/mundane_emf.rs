use bevy::prelude::*;
use unbehavior_core::behavior::{Behavior, MundaneEmfSourceKind, MundaneThermalKind};
use unbehavior_core::state::TileState;
use unboard_core::resources::mundane_emf::{MundaneEmfSource, MundaneEmfSources};
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_states_core::UIContextState;
use unmission_core::events::LevelReadyEvent;
use unmission_core::types::SimulationState;
use unnoise_core::weather::WeatherState;
use unspatial_core::position::Position;

/// Simulation-owned state for mundane electrical EMF sources (breaker, fridge, appliances).
#[derive(Resource, Debug)]
pub(crate) struct MundaneEmfSyncState {
    pub cache_populated: bool,
    pub cached_breakers: Vec<Entity>,
    pub prev_power_on: Option<bool>,
    pub compressor_active: bool,
    pub compressor_timer: f32,
}

impl Default for MundaneEmfSyncState {
    fn default() -> Self {
        Self {
            cache_populated: false,
            cached_breakers: Vec::new(),
            prev_power_on: None,
            compressor_active: true,
            compressor_timer: 42.0,
        }
    }
}

impl MundaneEmfSyncState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn populate_cache(
        &mut self,
        q_behavior: &Query<(Entity, &Behavior, &Position)>,
        mundane_emf: &mut MundaneEmfSources,
        room_topology: Option<&RoomTopology>,
    ) {
        self.cached_breakers.clear();
        mundane_emf.sources.clear();
        mundane_emf.window_positions.clear();
        mundane_emf.indoor_tiles.clear();
        if let Some(rooms) = room_topology {
            mundane_emf
                .indoor_tiles
                .extend(rooms.room_tiles.keys().cloned());
        }
        for (entity, b, pos) in q_behavior.iter() {
            if b.p.is_breaker {
                self.cached_breakers.push(entity);
            }
            if b.p.mundane_thermal_kind == MundaneThermalKind::ExteriorDraftWindow {
                mundane_emf.window_positions.push(*pos);
            }
            if b.p.mundane_emf_kind != MundaneEmfSourceKind::None {
                let mut src = MundaneEmfSource::new(entity, *pos, b.p.mundane_emf_kind);
                src.compressor_active = self.compressor_active;
                mundane_emf.sources.push(src);
            }
        }
        let power_on = is_building_power_on(&self.cached_breakers, q_behavior);
        mundane_emf.has_power = power_on;
        self.prev_power_on = Some(power_on);
        self.cache_populated = true;
    }
}

fn is_building_power_on(
    cached_breakers: &[Entity],
    q_behavior: &Query<(Entity, &Behavior, &Position)>,
) -> bool {
    if cached_breakers.is_empty() {
        // If a map has no breaker entity, assume baseline utility power is on.
        return true;
    }
    cached_breakers.iter().any(|&entity| {
        q_behavior
            .get(entity)
            .is_ok_and(|(_, b, _)| b.state() == TileState::On)
    })
}

fn populate_mundane_emf_cache(
    mut state: ResMut<MundaneEmfSyncState>,
    mut mundane_emf: ResMut<MundaneEmfSources>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
    room_topology: Option<Res<RoomTopology>>,
) {
    state.populate_cache(&q_behavior, &mut mundane_emf, room_topology.as_deref());
}

fn sync_mundane_emf_sources(
    time: Res<Time>,
    mut state: ResMut<MundaneEmfSyncState>,
    mut mundane_emf: ResMut<MundaneEmfSources>,
    q_behavior: Query<(Entity, &Behavior, &Position)>,
    room_topology: Option<Res<RoomTopology>>,
    weather: Option<Res<WeatherState>>,
    mut prev_sferic: Local<f32>,
) {
    if !state.cache_populated {
        state.populate_cache(&q_behavior, &mut mundane_emf, room_topology.as_deref());
    }

    let dt = time.delta_secs();
    let power_on = is_building_power_on(&state.cached_breakers, &q_behavior);
    if let Some(prev) = state.prev_power_on
        && prev != power_on
    {
        if power_on {
            mundane_emf.trigger_breaker_transients();
        } else {
            mundane_emf.clear_transients();
        }
    }
    state.prev_power_on = Some(power_on);
    mundane_emf.has_power = power_on;

    if let Some(ws) = weather.as_deref() {
        if ws.sferic_pulse > *prev_sferic + 0.01 {
            mundane_emf.trigger_sferic_pulse(ws.sferic_pulse);
        }
        *prev_sferic = ws.sferic_pulse;
    } else {
        *prev_sferic = 0.0;
    }

    if power_on {
        state.compressor_timer -= dt;
        if state.compressor_timer <= 0.0 {
            state.compressor_timer = 42.0;
            state.compressor_active = !state.compressor_active;
            mundane_emf.trigger_compressor_transients(state.compressor_active);
        }
    }

    mundane_emf.set_compressor_active(state.compressor_active);
    mundane_emf.tick_transients(dt);
}

fn cleanup_mundane_emf_sources(
    mut state: ResMut<MundaneEmfSyncState>,
    mut mundane_emf: ResMut<MundaneEmfSources>,
) {
    state.reset();
    mundane_emf.clear();
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<MundaneEmfSyncState>()
        .init_resource::<MundaneEmfSources>()
        .add_systems(OnExit(UIContextState::InGame), cleanup_mundane_emf_sources)
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            cleanup_mundane_emf_sources,
        )
        .add_systems(
            PostUpdate,
            populate_mundane_emf_cache.run_if(on_message::<LevelReadyEvent>),
        )
        .add_systems(
            Update,
            sync_mundane_emf_sources
                .run_if(in_state(UIContextState::InGame))
                .run_if(in_state(SimulationState::Ready)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use unbehavior_core::behavior::{BehaviorProperties, SpriteConfig, UnhaunterPropertyValue};
    use unboard_core::resources::mundane_emf::{
        BREAKER_STEADY_MG, BREAKER_TRANSIENT_PEAK_MG, MAX_MUNDANE_EMF_MG,
    };

    fn test_behavior(class: &str, variant: &str, state: &str) -> Behavior {
        let mut map = bevy::platform::collections::HashMap::new();
        map.insert(
            "sprite:variant".to_string(),
            UnhaunterPropertyValue::StringValue(variant.to_string()),
        );
        map.insert(
            "sprite:state".to_string(),
            UnhaunterPropertyValue::StringValue(state.to_string()),
        );
        map.insert(
            "sprite:orientation".to_string(),
            UnhaunterPropertyValue::StringValue("None".to_string()),
        );
        Behavior::from_config(SpriteConfig::from_class_str(
            Some(class),
            "A6x6x10".to_string(),
            0,
            BehaviorProperties::from_map(map),
        ))
    }

    #[test]
    fn sync_mundane_emf_tracks_breaker_flip_and_power_gate() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<MundaneEmfSyncState>()
            .init_resource::<MundaneEmfSources>()
            .add_systems(Update, sync_mundane_emf_sources);

        let pos = Position::new_i64(3, 3, 0);
        let breaker = app
            .world_mut()
            .spawn((test_behavior("Breaker", "Base", "On"), pos))
            .id();
        app.world_mut()
            .spawn((test_behavior("Appliance", "Fridge", "Off"), pos));

        app.update();
        let sources = app.world().resource::<MundaneEmfSources>();
        assert!(sources.has_power);
        assert_eq!(sources.sources.len(), 2);
        let stacked_mg = sources.sample_mg(&pos);
        assert!(stacked_mg >= BREAKER_STEADY_MG);
        assert!(stacked_mg <= MAX_MUNDANE_EMF_MG);

        // Flip breaker OFF -> immediate 0.0 mG
        app.world_mut()
            .entity_mut(breaker)
            .get_mut::<Behavior>()
            .unwrap()
            .set_state(TileState::Off);
        app.update();
        let sources = app.world().resource::<MundaneEmfSources>();
        assert!(!sources.has_power);
        assert_eq!(sources.sample_mg(&pos), 0.0);

        // Flip breaker back ON -> triggers 0.8s 8.0 mG transient, still clamped <= 8.5 mG
        app.world_mut()
            .entity_mut(breaker)
            .get_mut::<Behavior>()
            .unwrap()
            .set_state(TileState::On);
        app.update();
        let sources = app.world().resource::<MundaneEmfSources>();
        assert!(sources.has_power);
        let transient_mg = sources.sample_mg(&pos);
        assert!(transient_mg >= BREAKER_TRANSIENT_PEAK_MG - 0.1);
        assert!(transient_mg <= MAX_MUNDANE_EMF_MG);
    }

    #[test]
    fn sync_mundane_emf_injects_sferic_pulse_under_4_6_mg_cap() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs_f32(0.016));
        app.insert_resource(time);
        app.init_resource::<MundaneEmfSyncState>();
        app.init_resource::<MundaneEmfSources>();
        app.init_resource::<RoomTopology>();
        let mut ws = WeatherState::default();
        ws.trigger_lightning_strike(0.25, 0.0, false);
        app.insert_resource(ws);
        app.add_systems(Update, sync_mundane_emf_sources);

        app.update();
        let sources = app.world().resource::<MundaneEmfSources>();
        let outdoor_mg = sources.sample_mg(&Position::new_i64(0, 0, 0));
        assert!(
            (1.2..4.6).contains(&outdoor_mg),
            "expected outdoor sferic in 1.2..4.6 mG, got {outdoor_mg}"
        );
    }
}
