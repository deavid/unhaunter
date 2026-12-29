use bevy::prelude::{Reflect, ReflectDefault};
use serde::{Deserialize, Serialize};
use uninvestigation_core::ghost::GhostType;

/// Defines the behavioral personality of a ghost type, including interaction rates
/// for different actions at calm and angry states, plus six fuzzy behavioral axes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Reflect)]
#[reflect(Default)]
pub struct GhostPersonality {
    /// Rate for light/switch toggling actions per hour (calm, angry)
    /// This expands the existing LightFlicker behavior to include full toggles
    pub toggle_rate: (f32, f32),
    /// Rate for door slam actions per hour (calm, angry)
    /// This integrates with the existing DoorSlam behavior
    pub door_slam_rate: (f32, f32),
    /// Rate for door creak actions per hour (calm, angry)
    /// This is a new behavior - slow, subtle door movement
    pub door_creak_rate: (f32, f32),
    /// Rate for throwing objects per hour (calm, angry)
    /// This is a new behavior - fast object movement with parabolic arc
    pub throw_rate: (f32, f32),
    /// Rate for nudging objects per hour (calm, angry)
    /// This is a new behavior - small, quick object bump
    pub nudge_rate: (f32, f32),
    /// Rate for haunted object movement per hour (calm, angry)
    /// This is a new behavior - slow, eerie object sliding
    pub haunted_move_rate: (f32, f32),
    /// Rate for door locking per hour (calm, angry)
    /// This is a new behavior - temporary door locking with timer
    pub lock_rate: (f32, f32),
    /// Rate for breaker tripping per hour (calm, angry)
    /// This is a new behavior - cutting power to the entire house
    pub trip_breaker_rate: (f32, f32),

    // Behavioral Axes (Spec 23):
    /// Multiplier on `difficulty.ghost_attraction_to_breach()` during non-hunt roaming.
    /// > 1.0 = camps breach room tightly; < 1.0 = wanders wide hallways far from breach.
    pub breach_tether_mul: f32,
    /// Probability [0.0, 1.0] that a `Toggle` GIS action specifically targets an `ON` light switch to douse it,
    /// plus rage sensitivity modifier in brightly lit tiles (`lux > 0.55`).
    pub darkness_preference: f32,
    /// Probability [0.0, 1.0] of maintaining a favorite threshold door near its territory and
    /// easing it back ajar (`DoorCreak`) 10–22s after an investigator shuts it ("a door that won't stay shut").
    pub stubborn_threshold_affinity: f32,
    /// Interaction rate multiplier when >= 2 living investigators are within 5.5 tiles (or room is crowded).
    /// < 1.0 = shy/quiets down in crowds; > 1.0 = provoked/showy in crowds.
    pub crowd_activity_mul: f32,
    /// Rage buildup multiplier when >= 2 living investigators occupy the ghost's current room (`>= 1.0` territorial, `< 1.0` shy)
    /// vs baseline rage pacing (`base_rage_buildup_mul`).
    pub crowd_rage_mul: f32,
    pub base_rage_buildup_mul: f32,
}

impl Default for GhostPersonality {
    fn default() -> Self {
        Self {
            toggle_rate: (15.0, 50.0),
            door_slam_rate: (8.0, 30.0),
            door_creak_rate: (20.0, 40.0),
            throw_rate: (5.0, 15.0),
            nudge_rate: (12.0, 35.0),
            haunted_move_rate: (8.0, 25.0),
            lock_rate: (2.0, 8.0),
            trip_breaker_rate: (0.5, 2.0),
            breach_tether_mul: 1.0,
            darkness_preference: 0.0,
            stubborn_threshold_affinity: 0.0,
            crowd_activity_mul: 1.0,
            crowd_rage_mul: 1.0,
            base_rage_buildup_mul: 1.0,
        }
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[inline]
fn jitter_factor(seed: u64, lane: u64) -> f32 {
    let h = splitmix64(seed ^ lane.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    let u = ((h >> 40) as f32) / ((1u64 << 24) as f32);
    0.85 + u * 0.30
}

impl GhostPersonality {
    /// Creates a calm ghost personality with very low interaction rates
    pub fn calm() -> Self {
        Self {
            toggle_rate: (8.0, 25.0),
            door_slam_rate: (2.0, 12.0),
            door_creak_rate: (12.0, 25.0),
            throw_rate: (3.0, 10.0),
            nudge_rate: (8.0, 18.0),
            haunted_move_rate: (5.0, 15.0),
            lock_rate: (1.0, 5.0),
            trip_breaker_rate: (0.2, 1.5),
            ..Self::default()
        }
    }

    /// Creates an aggressive ghost personality with high interaction rates
    pub fn aggressive() -> Self {
        Self {
            toggle_rate: (25.0, 80.0),
            door_slam_rate: (15.0, 50.0),
            door_creak_rate: (20.0, 60.0),
            throw_rate: (12.0, 40.0),
            nudge_rate: (20.0, 65.0),
            haunted_move_rate: (15.0, 45.0),
            lock_rate: (5.0, 15.0),
            trip_breaker_rate: (1.0, 5.0),
            ..Self::default()
        }
    }

    /// Creates a poltergeist personality focused on object manipulation
    pub fn poltergeist() -> Self {
        Self {
            toggle_rate: (30.0, 70.0),
            door_slam_rate: (20.0, 45.0),
            door_creak_rate: (15.0, 35.0),
            throw_rate: (25.0, 60.0),
            nudge_rate: (35.0, 75.0),
            haunted_move_rate: (25.0, 55.0),
            lock_rate: (8.0, 20.0),
            trip_breaker_rate: (2.0, 6.0),
            ..Self::default()
        }
    }

    /// Creates a subtle ghost personality focused on atmospheric effects
    pub fn subtle() -> Self {
        Self {
            toggle_rate: (12.0, 35.0),
            door_slam_rate: (2.0, 8.0),
            door_creak_rate: (25.0, 50.0),
            throw_rate: (6.0, 18.0),
            nudge_rate: (10.0, 28.0),
            haunted_move_rate: (15.0, 35.0),
            lock_rate: (1.0, 5.0),
            trip_breaker_rate: (0.2, 1.5),
            ..Self::default()
        }
    }

    /// Family 1: Actively douses `ON` light switches (`darkness_preference = 0.85`),
    /// trips breakers at `2.2x` baseline, and grows agitated faster in bright rooms.
    pub fn darkness_keeper() -> Self {
        Self {
            toggle_rate: (22.0, 62.0),
            door_slam_rate: (10.0, 32.0),
            door_creak_rate: (16.0, 36.0),
            throw_rate: (6.0, 18.0),
            nudge_rate: (14.0, 38.0),
            haunted_move_rate: (10.0, 28.0),
            lock_rate: (2.0, 8.0),
            trip_breaker_rate: (1.1, 4.4),
            breach_tether_mul: 1.0,
            darkness_preference: 0.85,
            stubborn_threshold_affinity: 0.0,
            crowd_activity_mul: 1.0,
            crowd_rage_mul: 1.0,
            base_rage_buildup_mul: 1.0,
        }
    }

    /// Family 2: Maintains a favorite threshold door near the breach and eases it
    /// back ajar behind investigators ("a door that won't stay shut").
    pub fn threshold_guardian() -> Self {
        Self {
            toggle_rate: (12.0, 38.0),
            door_slam_rate: (10.0, 34.0),
            door_creak_rate: (32.0, 65.0),
            throw_rate: (4.0, 14.0),
            nudge_rate: (10.0, 30.0),
            haunted_move_rate: (8.0, 22.0),
            lock_rate: (4.0, 12.0),
            trip_breaker_rate: (0.4, 1.8),
            breach_tether_mul: 1.25,
            darkness_preference: 0.0,
            stubborn_threshold_affinity: 0.82,
            crowd_activity_mul: 1.0,
            crowd_rage_mul: 1.0,
            base_rage_buildup_mul: 1.0,
        }
    }

    /// Family 3: Camps tightly around its breach, slams doors aggressively, and
    /// escalates rage faster when multiple investigators crowd its room.
    pub fn territorial_homebody() -> Self {
        Self {
            toggle_rate: (14.0, 44.0),
            door_slam_rate: (16.0, 52.0),
            door_creak_rate: (18.0, 42.0),
            throw_rate: (8.0, 24.0),
            nudge_rate: (14.0, 40.0),
            haunted_move_rate: (10.0, 30.0),
            lock_rate: (4.0, 14.0),
            trip_breaker_rate: (0.6, 2.4),
            breach_tether_mul: 1.85,
            darkness_preference: 0.0,
            stubborn_threshold_affinity: 0.0,
            crowd_activity_mul: 1.15,
            crowd_rage_mul: 1.38,
            base_rage_buildup_mul: 1.05,
        }
    }

    /// Family 4: Patrols wide hallways far from the breach and occasionally drifts
    /// near solitary indoor investigators.
    pub fn wandering_stalker() -> Self {
        Self {
            toggle_rate: (14.0, 42.0),
            door_slam_rate: (6.0, 22.0),
            door_creak_rate: (22.0, 46.0),
            throw_rate: (5.0, 16.0),
            nudge_rate: (12.0, 34.0),
            haunted_move_rate: (10.0, 28.0),
            lock_rate: (2.0, 7.0),
            trip_breaker_rate: (0.5, 2.0),
            breach_tether_mul: 0.42,
            darkness_preference: 0.0,
            stubborn_threshold_affinity: 0.0,
            crowd_activity_mul: 1.0,
            crowd_rage_mul: 1.0,
            base_rage_buildup_mul: 1.0,
        }
    }

    /// Family 5: Throws, nudges, and moves haunted objects at `2.4x` baseline,
    /// grows showy in crowds, and takes slightly longer to build hunt rage.
    pub fn restless_poltergeist() -> Self {
        Self {
            toggle_rate: (24.0, 62.0),
            door_slam_rate: (14.0, 38.0),
            door_creak_rate: (14.0, 34.0),
            throw_rate: (12.0, 36.0),
            nudge_rate: (28.8, 84.0),
            haunted_move_rate: (19.2, 60.0),
            lock_rate: (5.0, 14.0),
            trip_breaker_rate: (0.8, 3.0),
            breach_tether_mul: 1.0,
            darkness_preference: 0.0,
            stubborn_threshold_affinity: 0.0,
            crowd_activity_mul: 1.25,
            crowd_rage_mul: 1.0,
            base_rage_buildup_mul: 0.88,
        }
    }

    /// Family 6: Quiets down when crowded and flares up in GIS activity when left
    /// uncrowded, rewarding remote CCTV/Recorder/MotionSensor observation.
    pub fn shy_elusive() -> Self {
        Self {
            toggle_rate: (12.0, 36.0),
            door_slam_rate: (4.0, 16.0),
            door_creak_rate: (22.0, 48.0),
            throw_rate: (5.0, 16.0),
            nudge_rate: (10.0, 28.0),
            haunted_move_rate: (14.0, 34.0),
            lock_rate: (1.5, 6.0),
            trip_breaker_rate: (0.3, 1.5),
            breach_tether_mul: 1.0,
            darkness_preference: 0.0,
            stubborn_threshold_affinity: 0.0,
            crowd_activity_mul: 0.30,
            crowd_rage_mul: 0.78,
            base_rage_buildup_mul: 1.0,
        }
    }

    /// Applies deterministic seeded per-mission jitter (`±15%`, i.e., `0.85..=1.15`)
    /// to continuous personality multipliers while preserving safe invariants.
    pub fn with_jitter(&self, seed: u64) -> Self {
        let scale_pair = |pair: (f32, f32), lane: u64| -> (f32, f32) {
            (
                (pair.0 * jitter_factor(seed, lane)).max(0.0),
                (pair.1 * jitter_factor(seed, lane + 1)).max(0.0),
            )
        };
        let scale_mul =
            |v: f32, lane: u64| -> f32 { (v * jitter_factor(seed, lane)).clamp(0.3, 2.5) };
        let scale_prob = |v: f32, lane: u64| -> f32 {
            if v <= 0.0 {
                0.0
            } else {
                (v * jitter_factor(seed, lane)).clamp(0.0, 1.0)
            }
        };

        Self {
            toggle_rate: scale_pair(self.toggle_rate, 1),
            door_slam_rate: scale_pair(self.door_slam_rate, 3),
            door_creak_rate: scale_pair(self.door_creak_rate, 5),
            throw_rate: scale_pair(self.throw_rate, 7),
            nudge_rate: scale_pair(self.nudge_rate, 9),
            haunted_move_rate: scale_pair(self.haunted_move_rate, 11),
            lock_rate: scale_pair(self.lock_rate, 13),
            trip_breaker_rate: scale_pair(self.trip_breaker_rate, 15),
            breach_tether_mul: scale_mul(self.breach_tether_mul, 17),
            darkness_preference: scale_prob(self.darkness_preference, 18),
            stubborn_threshold_affinity: scale_prob(self.stubborn_threshold_affinity, 19),
            crowd_activity_mul: scale_mul(self.crowd_activity_mul, 20),
            crowd_rage_mul: scale_mul(self.crowd_rage_mul, 21),
            base_rage_buildup_mul: scale_mul(self.base_rage_buildup_mul, 22),
        }
    }
}

pub trait GhostTypePersonalityExt {
    fn personality(&self) -> GhostPersonality;
}

impl GhostTypePersonalityExt for GhostType {
    fn personality(&self) -> GhostPersonality {
        use GhostType::*;

        match self {
            // 1. Darkness keepers (7)
            BaobhanSith | Obayifo | Barghest | Ghoul | Brume | Aswang | Jorogumo => {
                GhostPersonality::darkness_keeper()
            }

            // 2. Threshold guardians (7)
            Domovoy | BeanSidhe | HobsTally | Dullahan | OldNan | GreyLady | BrownLady => {
                GhostPersonality::threshold_guardian()
            }

            // 3. Territorial homebodies (7)
            Gashadokuro | Namahage | Widow | Morag | Cairbre | Ailill | Bugbear => {
                GhostPersonality::territorial_homebody()
            }

            // 4. Wandering stalkers (8)
            WillOWisp | Ghostlight | Curupira | Phooka | LaLlorona | GrayMan | LadyInWhite
            | Muirgheas => GhostPersonality::wandering_stalker(),

            // 5. Restless poltergeists (7)
            Leprechaun | Boggart | Dybbuk | Tengu | Kappa | Afrit | Tsuchinoko => {
                GhostPersonality::restless_poltergeist()
            }

            // 6. Shy & elusive (8)
            Fionnuala | Oonagh | Mider | Orla | Finvarra | Caoilte | Ceara | Maresca => {
                GhostPersonality::shy_elusive()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_44_ghost_types_partition_cleanly_across_six_families_within_bounds() {
        let all_ghosts: Vec<GhostType> = GhostType::all().collect();
        assert_eq!(all_ghosts.len(), 44);

        let unique: HashSet<GhostType> = all_ghosts.iter().copied().collect();
        assert_eq!(unique.len(), 44);

        let mut darkness_count = 0usize;
        let mut threshold_count = 0usize;
        let mut territorial_count = 0usize;
        let mut stalker_count = 0usize;
        let mut poltergeist_count = 0usize;
        let mut shy_count = 0usize;

        for ghost in &all_ghosts {
            let p = ghost.personality();
            for v in [
                p.breach_tether_mul,
                p.crowd_activity_mul,
                p.crowd_rage_mul,
                p.base_rage_buildup_mul,
            ] {
                assert!(v.is_finite(), "{ghost:?} has non-finite multiplier {v}");
                assert!(
                    (0.3..=2.5).contains(&v),
                    "{ghost:?} multiplier {v} out of [0.3, 2.5]"
                );
            }
            assert!((0.0..=1.0).contains(&p.darkness_preference));
            assert!((0.0..=1.0).contains(&p.stubborn_threshold_affinity));

            if p.darkness_preference > 0.6 {
                darkness_count += 1;
            } else if p.stubborn_threshold_affinity > 0.5 {
                threshold_count += 1;
            } else if p.breach_tether_mul > 1.5 {
                territorial_count += 1;
            } else if p.breach_tether_mul < 0.6 {
                stalker_count += 1;
            } else if p.crowd_activity_mul > 1.1 && p.base_rage_buildup_mul < 1.0 {
                poltergeist_count += 1;
            } else if p.crowd_activity_mul < 0.5 {
                shy_count += 1;
            } else {
                panic!("{ghost:?} did not match any of the 6 behavioral families: {p:?}");
            }
        }

        assert_eq!(darkness_count, 7);
        assert_eq!(threshold_count, 7);
        assert_eq!(territorial_count, 7);
        assert_eq!(stalker_count, 8);
        assert_eq!(poltergeist_count, 7);
        assert_eq!(shy_count, 8);
        assert_eq!(
            darkness_count
                + threshold_count
                + territorial_count
                + stalker_count
                + poltergeist_count
                + shy_count,
            44
        );
    }

    #[test]
    fn jitter_is_deterministic_stays_within_fifteen_percent_and_preserves_family_signatures() {
        for ghost in GhostType::all() {
            let base = ghost.personality();
            for seed in [1_u64, 42, 1337, 0xDEAD_BEEF_CAFE_BABE, u64::MAX] {
                let jittered = base.with_jitter(seed);
                assert_eq!(jittered, base.with_jitter(seed));

                let check_mul = |j: f32, b: f32, name: &str| {
                    assert!(j.is_finite());
                    assert!(
                        (0.3..=2.5).contains(&j),
                        "{ghost:?} {name}={j} out of [0.3, 2.5]"
                    );
                    let lo = (b * 0.85 - 1e-5).max(0.3);
                    let hi = (b * 1.15 + 1e-5).min(2.5);
                    assert!(
                        (lo..=hi).contains(&j),
                        "{ghost:?} {name}={j} outside ±15% of {b} ([{lo}, {hi}])"
                    );
                };

                check_mul(
                    jittered.breach_tether_mul,
                    base.breach_tether_mul,
                    "breach_tether_mul",
                );
                check_mul(
                    jittered.crowd_activity_mul,
                    base.crowd_activity_mul,
                    "crowd_activity_mul",
                );
                check_mul(
                    jittered.crowd_rage_mul,
                    base.crowd_rage_mul,
                    "crowd_rage_mul",
                );
                check_mul(
                    jittered.base_rage_buildup_mul,
                    base.base_rage_buildup_mul,
                    "base_rage_buildup_mul",
                );

                assert!((0.0..=1.0).contains(&jittered.darkness_preference));
                assert!((0.0..=1.0).contains(&jittered.stubborn_threshold_affinity));
                if base.darkness_preference > 0.6 {
                    assert!(jittered.darkness_preference > 0.6);
                }
                if base.stubborn_threshold_affinity > 0.5 {
                    assert!(jittered.stubborn_threshold_affinity > 0.5);
                }
                if base.breach_tether_mul < 0.6 {
                    assert!(jittered.breach_tether_mul < 0.6);
                }
                if base.crowd_activity_mul < 0.5 {
                    assert!(jittered.crowd_activity_mul < 0.5);
                }
            }
        }
    }
}
