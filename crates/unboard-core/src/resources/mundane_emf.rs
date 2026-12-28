use bevy::prelude::*;
use unbehavior_core::behavior::MundaneEmfSourceKind;
use unspatial_core::position::Position;

/// Strict upper bound on mundane building EMF contribution (mG).
/// Guaranteed below EMF 4 (`10.0 mG`) and EMF 5 (`20.0 mG`).
pub const MAX_MUNDANE_EMF_MG: f32 = 8.5;

/// Duration (seconds) of the EMF switching transient when a main breaker flips ON.
pub const BREAKER_TRANSIENT_SECS: f32 = 0.8;
/// Peak EMF (mG) of a main breaker switching transient (~EMF 3).
pub const BREAKER_TRANSIENT_PEAK_MG: f32 = 8.0;
/// Steady 50/60 Hz magnetic hum (mG) at a live breaker panel (`d = 0`).
pub const BREAKER_STEADY_MG: f32 = 4.8;
/// Maximum distance (tiles) where a breaker panel contributes mundane EMF.
pub const BREAKER_MAX_DIST: f32 = 2.2;

/// Duration (seconds) of the EMF relay click transient when a compressor cycles ON or OFF.
pub const COMPRESSOR_TRANSIENT_SECS: f32 = 0.6;
/// Peak EMF (mG) of a compressor relay click transient (~EMF 3).
pub const COMPRESSOR_TRANSIENT_PEAK_MG: f32 = 7.2;
/// Steady EMF (mG) while a fridge/freezer/cooler compressor is actively humming.
pub const COMPRESSOR_ACTIVE_MG: f32 = 3.6;
/// Idle standby EMF (mG) between compressor cycles.
pub const COMPRESSOR_IDLE_MG: f32 = 0.4;
/// Maximum distance (tiles) where a cycling compressor contributes mundane EMF.
pub const COMPRESSOR_MAX_DIST: f32 = 1.8;

/// Maximum distance (tiles) where general kitchen/laundry/office appliances contribute standby EMF.
pub const APPLIANCE_MAX_DIST: f32 = 1.3;

/// Floor-separation weighting factor for mundane EMF falloff.
const FLOOR_WEIGHT: f32 = 3.5;

/// A single mundane electrical EMF emitter tracked on the active map.
#[derive(Debug, Clone, PartialEq)]
pub struct MundaneEmfSource {
    pub entity: Entity,
    pub position: Position,
    pub kind: MundaneEmfSourceKind,
    /// Remaining duration (seconds) of a switching transient spike.
    pub transient_timer: f32,
    /// Total duration (seconds) of the active switching transient (for decay curve).
    pub transient_duration: f32,
    /// Peak mG of the active switching transient.
    pub transient_peak_mg: f32,
    /// For `CyclingCompressor`: true while actively humming, false while idle.
    pub compressor_active: bool,
}

impl MundaneEmfSource {
    pub fn new(entity: Entity, position: Position, kind: MundaneEmfSourceKind) -> Self {
        Self {
            entity,
            position,
            kind,
            transient_timer: 0.0,
            transient_duration: 0.0,
            transient_peak_mg: 0.0,
            compressor_active: true,
        }
    }

    pub fn trigger_transient(&mut self, duration_secs: f32, peak_mg: f32) {
        self.transient_timer = duration_secs.max(0.0);
        self.transient_duration = duration_secs.max(0.001);
        self.transient_peak_mg = peak_mg.clamp(0.0, MAX_MUNDANE_EMF_MG);
    }

    pub fn tick(&mut self, dt: f32) {
        if self.transient_timer > 0.0 {
            self.transient_timer = (self.transient_timer - dt).max(0.0);
        }
    }

    /// Computes this source's EMF contribution (mG) at `sample_pos` assuming building power is ON.
    pub fn sample_mg(&self, sample_pos: &Position) -> f32 {
        let d = sample_pos.distance_zf(&self.position, FLOOR_WEIGHT);
        let transient_frac = if self.transient_timer > 0.0 && self.transient_duration > 0.0 {
            (self.transient_timer / self.transient_duration).clamp(0.0, 1.0)
        } else {
            0.0
        };

        match self.kind {
            MundaneEmfSourceKind::None => 0.0,
            MundaneEmfSourceKind::BreakerPanel => {
                if d > BREAKER_MAX_DIST {
                    return 0.0;
                }
                let falloff = 1.0 / (1.0 + (d / 0.9).powi(2));
                let peak = if transient_frac > 0.0 {
                    BREAKER_STEADY_MG
                        + (self.transient_peak_mg - BREAKER_STEADY_MG).max(0.0) * transient_frac
                } else {
                    BREAKER_STEADY_MG
                };
                peak * falloff
            }
            MundaneEmfSourceKind::CyclingCompressor => {
                if d > COMPRESSOR_MAX_DIST {
                    return 0.0;
                }
                let falloff = 1.0 / (1.0 + (d / 0.85).powi(2));
                let base = if self.compressor_active {
                    COMPRESSOR_ACTIVE_MG
                } else {
                    COMPRESSOR_IDLE_MG
                };
                let peak = if transient_frac > 0.0 {
                    base + (self.transient_peak_mg - base).max(0.0) * transient_frac
                } else {
                    base
                };
                peak * falloff
            }
            MundaneEmfSourceKind::KitchenOrLaundryAppliance => {
                if d > APPLIANCE_MAX_DIST {
                    return 0.0;
                }
                let falloff = 1.0 / (1.0 + (d / 0.7).powi(2));
                // Deterministic standby hum in 1.8..=2.6 mG based on fixture tile coordinates.
                let hash = ((self.position.x.round() as i64).wrapping_mul(73_856_093)
                    ^ (self.position.y.round() as i64).wrapping_mul(19_349_663)
                    ^ (self.position.z.round() as i64).wrapping_mul(83_492_791))
                .unsigned_abs();
                let standby_mg = 1.8 + ((hash % 9) as f32) * 0.1; // 1.8 ..= 2.6 mG
                standby_mg * falloff
            }
        }
    }
}

/// Decoupled read-only-for-instruments registry of mundane building EMF sources.
///
/// Updated when building power or compressor cycles change, and sampled by `EMFMeter`
/// without coupling `ungearitems-plugin` to `unworldaudio-plugin`.
#[derive(Resource, Debug, Default, Clone)]
pub struct MundaneEmfSources {
    /// Whether main building power is currently ON.
    pub has_power: bool,
    /// Tracked mundane electrical sources on the current map.
    pub sources: Vec<MundaneEmfSource>,
}

impl MundaneEmfSources {
    pub fn clear(&mut self) {
        self.has_power = false;
        self.sources.clear();
    }

    pub fn tick_transients(&mut self, dt: f32) {
        for source in &mut self.sources {
            source.tick(dt);
        }
    }

    pub fn trigger_breaker_transients(&mut self) {
        for source in &mut self.sources {
            if source.kind == MundaneEmfSourceKind::BreakerPanel {
                source.trigger_transient(BREAKER_TRANSIENT_SECS, BREAKER_TRANSIENT_PEAK_MG);
            }
        }
    }

    pub fn trigger_compressor_transients(&mut self, compressor_active: bool) {
        for source in &mut self.sources {
            if source.kind == MundaneEmfSourceKind::CyclingCompressor {
                source.compressor_active = compressor_active;
                source.trigger_transient(COMPRESSOR_TRANSIENT_SECS, COMPRESSOR_TRANSIENT_PEAK_MG);
            }
        }
    }

    pub fn set_compressor_active(&mut self, compressor_active: bool) {
        for source in &mut self.sources {
            if source.kind == MundaneEmfSourceKind::CyclingCompressor {
                source.compressor_active = compressor_active;
            }
        }
    }

    pub fn clear_transients(&mut self) {
        for source in &mut self.sources {
            source.transient_timer = 0.0;
        }
    }

    /// Samples total mundane EMF (mG) at `pos`, strictly power-gated and clamped `<= MAX_MUNDANE_EMF_MG`.
    pub fn sample_mg(&self, pos: &Position) -> f32 {
        if !self.has_power {
            return 0.0;
        }
        let mut total = 0.0_f32;
        for source in &self.sources {
            total += source.sample_mg(pos);
            if total >= MAX_MUNDANE_EMF_MG {
                return MAX_MUNDANE_EMF_MG;
            }
        }
        total.clamp(0.0, MAX_MUNDANE_EMF_MG)
    }
}

/// Combines paranormal EMF and mundane building EMF without ever letting mundane EMF
/// push a non-EMF5 reading into EMF 4 (`>= 10.0 mG`) or EMF 5 (`>= 20.0 mG`).
pub fn combine_paranormal_and_mundane_emf(paranormal_mg: f32, mundane_mg: f32) -> f32 {
    let paranormal = paranormal_mg.max(0.0);
    let mundane = mundane_mg.clamp(0.0, MAX_MUNDANE_EMF_MG);
    if paranormal >= MAX_MUNDANE_EMF_MG {
        paranormal
    } else {
        paranormal.hypot(mundane).min(MAX_MUNDANE_EMF_MG)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaker_off_drops_all_mundane_emf_to_zero() {
        let pos = Position::new_i64(5, 5, 0);
        let mut registry = MundaneEmfSources {
            has_power: true,
            sources: vec![
                MundaneEmfSource::new(
                    Entity::from_bits(1),
                    pos,
                    MundaneEmfSourceKind::BreakerPanel,
                ),
                MundaneEmfSource::new(
                    Entity::from_bits(2),
                    pos,
                    MundaneEmfSourceKind::CyclingCompressor,
                ),
                MundaneEmfSource::new(
                    Entity::from_bits(3),
                    pos,
                    MundaneEmfSourceKind::KitchenOrLaundryAppliance,
                ),
            ],
        };
        registry.trigger_breaker_transients();
        registry.trigger_compressor_transients(true);
        assert!(registry.sample_mg(&pos) > 4.0);

        registry.has_power = false;
        assert_eq!(registry.sample_mg(&pos), 0.0);
    }

    #[test]
    fn stacked_breaker_and_fridge_transients_never_exceed_clamp() {
        let pos = Position::new_i64(4, 4, 0);
        let mut registry = MundaneEmfSources {
            has_power: true,
            sources: vec![
                MundaneEmfSource::new(
                    Entity::from_bits(10),
                    pos,
                    MundaneEmfSourceKind::BreakerPanel,
                ),
                MundaneEmfSource::new(
                    Entity::from_bits(11),
                    pos,
                    MundaneEmfSourceKind::CyclingCompressor,
                ),
                MundaneEmfSource::new(
                    Entity::from_bits(12),
                    pos,
                    MundaneEmfSourceKind::KitchenOrLaundryAppliance,
                ),
            ],
        };
        registry.trigger_breaker_transients();
        registry.trigger_compressor_transients(true);

        let mg = registry.sample_mg(&pos);
        assert!(
            mg <= MAX_MUNDANE_EMF_MG,
            "mundane EMF {mg} exceeded clamp {MAX_MUNDANE_EMF_MG}"
        );
        assert!(mg < 10.0, "mundane EMF must remain strictly below EMF 4");
        assert!(mg < 20.0, "mundane EMF must never approach EMF 5");
    }

    #[test]
    fn combine_never_pushes_emf4_paranormal_into_emf5() {
        // Non-EMF5 ghost at strong EMF 4 (14.5 mG) right next to a max mundane source (8.5 mG).
        let combined = combine_paranormal_and_mundane_emf(14.5, 8.5);
        assert_eq!(combined, 14.5);
        assert!(combined < 20.0);

        // True EMF 5 ghost (22.0 mG) stays EMF 5.
        assert_eq!(combine_paranormal_and_mundane_emf(22.0, 4.8), 22.0);

        // Quiet room + live breaker (4.8 mG) reads 4.8 mG.
        assert!((combine_paranormal_and_mundane_emf(0.0, 4.8) - 4.8).abs() < 1e-4);
    }

    #[test]
    fn breaker_falloff_and_cutoff() {
        let breaker = MundaneEmfSource::new(
            Entity::from_bits(1),
            Position::new_i64(0, 0, 0),
            MundaneEmfSourceKind::BreakerPanel,
        );
        let at_zero = breaker.sample_mg(&Position::new_i64(0, 0, 0));
        assert!((at_zero - BREAKER_STEADY_MG).abs() < 1e-4);

        let at_one = breaker.sample_mg(&Position::new_i64(1, 0, 0));
        assert!(at_one > 1.5 && at_one < at_zero);

        let past_cutoff = breaker.sample_mg(&Position::new_i64(3, 0, 0));
        assert_eq!(past_cutoff, 0.0);
    }

    #[test]
    fn compressor_active_idle_and_relay_transient() {
        let pos = Position::new_i64(2, 2, 0);
        let mut fridge = MundaneEmfSource::new(
            Entity::from_bits(2),
            pos,
            MundaneEmfSourceKind::CyclingCompressor,
        );
        fridge.compressor_active = true;
        assert!((fridge.sample_mg(&pos) - COMPRESSOR_ACTIVE_MG).abs() < 1e-4);

        fridge.compressor_active = false;
        assert!((fridge.sample_mg(&pos) - COMPRESSOR_IDLE_MG).abs() < 1e-4);

        fridge.trigger_transient(COMPRESSOR_TRANSIENT_SECS, COMPRESSOR_TRANSIENT_PEAK_MG);
        assert!((fridge.sample_mg(&pos) - COMPRESSOR_TRANSIENT_PEAK_MG).abs() < 1e-4);

        fridge.tick(COMPRESSOR_TRANSIENT_SECS + 0.05);
        assert!((fridge.sample_mg(&pos) - COMPRESSOR_IDLE_MG).abs() < 1e-4);
    }
}
