use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use unaudiospatial_core::emitter::LocalAudioEmitter;
use unfog_core::components::MiasmaSource;
use unfog_core::miasma::MiasmaGrid;
use ungear_core::components::core::{
    Battery, Electronic, GearSprite, ItemName, StatusAccentColor, StatusText,
};
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungear_core::types::gear::utils::on_off;
pub(crate) use ungearitems_core::components::ionmeter::IonMeter;
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::resources::LocalPlayerRole;
use unspatial_core::boardposition::BoardPosition;
use unspatial_core::position::Position;

use super::equipment_audio_volume;
use crate::metrics;

const ION_WAKE_STEP_SECS: f32 = 0.25; // 4 Hz update cadence
const ION_WAKE_HALF_LIFE_SECS: f32 = 20.0;
const ION_WAKE_PRUNE_THRESHOLD: f32 = 0.02;
const ION_MAX_EV: f32 = 120.0;

const COLOR_ION_FRESH: Color = Color::srgb(0.35, 0.92, 0.98);
const COLOR_ION_FADING: Color = Color::srgb(0.65, 0.88, 0.95);

/// Lightweight sparse ion-wake field derived strictly from fair client-visible `MiasmaSource`
/// and `MiasmaGrid` velocity/pressure wake (Law 6: never imports `GhostSprite`!).
#[derive(Resource, Debug, Default)]
pub(crate) struct IonWakeGrid {
    pub(crate) tiles: HashMap<BoardPosition, f32>,
    pub(crate) accum_secs: f32,
}

impl IonWakeGrid {
    pub(crate) fn decay_step(&mut self, dt_secs: f32) {
        let factor = 0.5_f32.powf(dt_secs / ION_WAKE_HALF_LIFE_SECS);
        self.tiles.retain(|_, v| {
            *v *= factor;
            *v >= ION_WAKE_PRUNE_THRESHOLD
        });
    }

    pub(crate) fn deposit(&mut self, bpos: BoardPosition, amount: f32) {
        if amount <= 0.0 {
            return;
        }
        let entry = self.tiles.entry(bpos).or_insert(0.0);
        *entry = (*entry + amount).min(1.0);
    }

    pub(crate) fn sample_ev(&self, bpos: &BoardPosition) -> f32 {
        let center = self.tiles.get(bpos).copied().unwrap_or(0.0);
        let mut best_neighbor = 0.0_f32;
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let nb = BoardPosition {
                x: bpos.x + dx,
                y: bpos.y + dy,
                z: bpos.z,
            };
            if let Some(&v) = self.tiles.get(&nb) {
                best_neighbor = best_neighbor.max(v * 0.45);
            }
        }
        (center.max(best_neighbor) * ION_MAX_EV).clamp(0.0, ION_MAX_EV)
    }
}

pub(crate) fn sprite_for_ion_ev(is_on: bool, ev: f32) -> GearSpriteID {
    if !is_on {
        GearSpriteID::IonMeterOff
    } else if ev > 60.0 {
        GearSpriteID::IonMeter2
    } else if ev >= 20.0 {
        GearSpriteID::IonMeter1
    } else {
        GearSpriteID::IonMeter0
    }
}

pub(crate) fn update_ion_wake_grid(
    time: Res<Time>,
    mut wake: ResMut<IonWakeGrid>,
    miasma_grid: Option<Res<MiasmaGrid>>,
    q_sources: Query<(&Position, &MiasmaSource)>,
) {
    wake.accum_secs += time.delta_secs();
    if wake.accum_secs < ION_WAKE_STEP_SECS {
        return;
    }
    let step_dt = wake.accum_secs;
    wake.accum_secs = 0.0;

    wake.decay_step(step_dt);

    // Deposit ions from active MiasmaSource emitters (strictly fair client data).
    for (pos, src) in q_sources.iter() {
        let activity = (src.emission_rate.max(0.0) * 0.6
            + src.directional_push.length() * 0.35
            + src.agitation * 0.5)
            .clamp(0.0, 1.0);
        if activity > 0.05 {
            wake.deposit(pos.to_board_position(), activity * step_dt * 1.6);
        }
    }

    // Also deposit wake along active miasma velocity trails in MiasmaGrid.
    if let Some(grid) = miasma_grid.as_deref() {
        let (dx, dy, dz) = grid.velocity_field.dim();
        for z in 0..dz {
            for x in 0..dx {
                for y in 0..dy {
                    let vel = grid.velocity_field[[x, y, z]].length();
                    if vel > 0.15 {
                        let deposit = ((vel - 0.15) * 0.45 * step_dt).min(0.35);
                        wake.deposit(
                            BoardPosition {
                                x: x as i64,
                                y: y as i64,
                                z: z as i64,
                            },
                            deposit,
                        );
                    }
                }
            }
        }
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn update_ionmeter(
    mut commands: Commands,
    time: Res<Time>,
    wake: Res<IonWakeGrid>,
    mut q_ionmeter: Query<(
        Entity,
        &mut IonMeter,
        &Position,
        Option<&EquipmentPosition>,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &mut Battery,
        &Electronic,
        &ItemName,
    )>,
    mut audio: LocalAudioEmitter,
) {
    let measure = metrics::IONMETER_UPDATE.time_measure();
    let dt = time.delta_secs();

    for (
        entity,
        mut meter,
        pos,
        ep,
        mut status,
        accent,
        mut sprite,
        toggle,
        mut battery,
        electronic,
        name,
    ) in q_ionmeter.iter_mut()
    {
        battery.drain_rate = if toggle.is_on { 1.0 / 600.0 } else { 0.0 };

        let target_ev = if toggle.is_on {
            wake.sample_ev(&pos.to_board_position())
        } else {
            0.0
        };
        let alpha = (dt / 0.35).clamp(0.0, 1.0);
        meter.ev_reading += (target_ev - meter.ev_reading) * alpha;

        sprite.0 = sprite_for_ion_ev(toggle.is_on, meter.ev_reading).to_visual_key();

        let on_s = on_off(toggle.is_on);
        let (msg, accent_color) = if !toggle.is_on {
            (String::new(), None)
        } else if electronic.glitch_timer > 0.0 {
            ("Reading: ERR".to_string(), None)
        } else {
            if meter.ev_reading > 12.0 {
                meter.click_timer -= dt;
                if meter.click_timer <= 0.0 {
                    let hz = 0.6 + (meter.ev_reading / ION_MAX_EV).clamp(0.0, 1.0) * 4.0;
                    meter.click_timer = 1.0 / hz;
                    let vol = equipment_audio_volume(ep, 0.22, 0.16, 0.10);
                    if vol > 0.0 {
                        audio.play_audio("sounds/effects-chirp-click.ogg".into(), vol, pos);
                    }
                }
            }
            if meter.ev_reading > 60.0 {
                (
                    format!("Ion Trail: {:.0} eV (FRESH WAKE)", meter.ev_reading),
                    Some(COLOR_ION_FRESH),
                )
            } else if meter.ev_reading >= 20.0 {
                (
                    format!("Ion Trail: {:.0} eV (FADING)", meter.ev_reading),
                    Some(COLOR_ION_FADING),
                )
            } else {
                (
                    format!("Ion Trail: {:.0} eV (TRACE)", meter.ev_reading),
                    None,
                )
            }
        };

        status.0 = format!("{}: {}\n{}", name.0, on_s, msg);
        if let Some(mut acc) = accent {
            acc.0 = accent_color;
        } else if accent_color.is_some() {
            commands
                .entity(entity)
                .insert(StatusAccentColor(accent_color));
        }
    }

    measure.end_ms();
}

fn reset_ion_wake_grid(mut wake: ResMut<IonWakeGrid>) {
    *wake = IonWakeGrid::default();
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<IonWakeGrid>()
        .add_systems(
            OnExit(uncommon_states_core::UIContextState::InGame),
            reset_ion_wake_grid,
        )
        .add_systems(
            OnEnter(unmission_core::types::SimulationState::TearingDown),
            reset_ion_wake_grid,
        )
        .add_systems(
            Update,
            (update_ion_wake_grid, update_ionmeter)
                .chain()
                .run_if(resource_exists::<LocalPlayerRole>),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ion_wake_grid_decays_with_20s_half_life_and_drives_all_four_sprites() {
        let mut grid = IonWakeGrid::default();
        let tile = BoardPosition { x: 4, y: 4, z: 0 };
        grid.deposit(tile.clone(), 1.0);
        assert!((grid.sample_ev(&tile) - 120.0).abs() < 1e-3);
        assert_eq!(sprite_for_ion_ev(false, 120.0), GearSpriteID::IonMeterOff);
        assert_eq!(sprite_for_ion_ev(true, 100.0), GearSpriteID::IonMeter2);

        // After 20s -> half-life (~60 eV) -> IonMeter1.
        grid.decay_step(20.0);
        let after_20s = grid.sample_ev(&tile);
        assert!(
            (after_20s - 60.0).abs() < 1.0,
            "expected ~60 eV, got {after_20s}"
        );
        assert_eq!(sprite_for_ion_ev(true, 40.0), GearSpriteID::IonMeter1);

        // After another 40s (total 60s = 3 half-lives -> 15 eV) -> IonMeter0.
        grid.decay_step(40.0);
        let after_60s = grid.sample_ev(&tile);
        assert!(
            (after_60s - 15.0).abs() < 1.0,
            "expected ~15 eV, got {after_60s}"
        );
        assert_eq!(sprite_for_ion_ev(true, after_60s), GearSpriteID::IonMeter0);

        // After 100 more seconds -> pruned below 0.02.
        grid.decay_step(100.0);
        assert!(grid.tiles.is_empty());
    }
}
