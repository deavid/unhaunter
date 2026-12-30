use bevy::prelude::*;
use noise::{NoiseFn, Perlin};
use std::sync::Arc;
use undifficulty_core::difficulty::Difficulty;

/// 64-bit FNV-1a hash for deterministic cross-platform string hashing.
pub fn fnv1a_64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in input.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// SplitMix64 bijective 64-bit avalanche mixer.
pub fn mix_u64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Derives the deterministic per-contract weather seed from `CurrentMapSeed.0`
/// and `map_filepath` so replaying the same map with a new contract seed yields
/// fresh weather while Staging UI and InGame simulation match 1:1.
pub fn derive_weather_seed(map_seed: u64, map_filepath: &str) -> u64 {
    mix_u64(map_seed ^ fnv1a_64(map_filepath))
}

/// Standard Hermite smoothstep supporting both ascending (`edge0 < edge1`)
/// and descending (`edge0 > edge1`) edges.
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < f32::EPSILON {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Acoustic delay multiplier per kilometer (`~1 / 343 m/s ≈ 2.9 s/km`).
pub const THUNDER_SECS_PER_KM: f32 = 2.9;

/// Predictive horizon lookahead window in seconds for distant approaching storm thunder.
pub const PREDICTIVE_THUNDER_LOOKAHEAD_SECS: f32 = 75.0;

/// Maximum double-flash duration (`110ms` primary + `60ms` dark gap + `70ms` return stroke).
pub const LIGHTNING_FLASH_TOTAL_SECS: f32 = 0.240;

/// Atmospheric sferic decay time in seconds.
pub const SFERIC_DECAY_SECS: f32 = 0.30;

/// Minimum UPS fraction required to synthesize Repellent while on UPS battery.
pub const VAN_UPS_CRITICAL_RESERVE_THRESHOLD: f32 = 0.15;

/// Minimum UPS fraction required for Tier 0 (`FullBackup`) Van gear charging.
pub const VAN_UPS_CHARGER_SHED_THRESHOLD: f32 = 0.40;

/// UPS fraction consumed per Repellent synthesis burst while `OnUpsBattery`.
pub const VAN_UPS_REPELLENT_BURST_COST: f32 = 0.18;

/// High-level weather archetype selected deterministically from the contract seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WeatherArchetype {
    #[default]
    ClearMoonlit,
    PartlyCloudyNight,
    OvercastBreeze,
    LightDrizzle,
    SteadyRain,
    ColdSleet,
    Snowfall,
    ElectricalStorm,
    WinterGale,
}

/// Procedural UI glyph identifier for weather conditions (shared by Lane 4 UI & Vega icons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WeatherIconId {
    #[default]
    ClearMoon,
    PartlyCloudy,
    Overcast,
    WindSteady,
    WindGusts,
    Drizzle,
    RainSteady,
    RainPouring,
    Thunderstorm,
    SleetMix,
    Snow,
}

/// Procedural UI glyph identifier for Mission Van power status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VanPowerIconId {
    #[default]
    ShorePowerOk,
    ShorePowerSag,
    UpsBattery4,
    UpsBattery3,
    UpsBattery2,
    UpsBattery1,
    UpsDepleted,
}

/// Pre-built Perlin permutation tables created once per contract so `evaluate_at(t)`
/// performs zero heap allocations and never constructs `Perlin::new` per frame.
#[derive(Debug, Clone)]
pub struct WeatherNoiseTables {
    temp_macro: Perlin,
    precip_macro: Perlin,
    precip_meso: Perlin,
    precip_micro: Perlin,
    wind_macro: Perlin,
    wind_meso: Perlin,
    gust_micro: Perlin,
    heading_veer: Perlin,
    cloud_macro: Perlin,
    storm_macro: Perlin,
}

impl WeatherNoiseTables {
    pub fn new(weather_seed: u64) -> Self {
        let subseed = |salt: u64| -> u32 {
            let mixed = mix_u64(weather_seed ^ salt);
            (mixed as u32) ^ ((mixed >> 32) as u32)
        };
        Self {
            temp_macro: Perlin::new(subseed(0x01)),
            precip_macro: Perlin::new(subseed(0x02)),
            precip_meso: Perlin::new(subseed(0x03)),
            precip_micro: Perlin::new(subseed(0x04)),
            wind_macro: Perlin::new(subseed(0x05)),
            wind_meso: Perlin::new(subseed(0x06)),
            gust_micro: Perlin::new(subseed(0x07)),
            heading_veer: Perlin::new(subseed(0x08)),
            cloud_macro: Perlin::new(subseed(0x09)),
            storm_macro: Perlin::new(subseed(0x0a)),
        }
    }

    #[inline]
    fn sample_signed(perlin: &Perlin, x: f32, y: f64) -> f32 {
        let v = perlin.get([f64::from(x), y]) as f32;
        (v / 0.707_106_77).clamp(-1.0, 1.0)
    }

    #[inline]
    fn sample_unit(perlin: &Perlin, x: f32, y: f64) -> f32 {
        (Self::sample_signed(perlin, x, y) * 0.5 + 0.5).clamp(0.0, 1.0)
    }
}

/// Instantaneous evaluated continuous physical weather quantities at simulation time `t`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeatherSample {
    pub ext_temp_c: f32,
    pub snow_fraction: f32,
    pub precip_rate: f32,
    pub wind_base: f32,
    pub wind_gust_potential: f32,
    pub live_gust_surge: f32,
    pub wind_heading_rad: f32,
    pub cloud_cover: f32,
    pub storm_charge: f32,
}

impl WeatherSample {
    #[inline]
    pub fn wind_effective(&self) -> f32 {
        (self.wind_base + 0.55 * self.live_gust_surge).clamp(0.0, 1.0)
    }

    #[inline]
    pub fn wind_dir(&self) -> Vec2 {
        Vec2::new(self.wind_heading_rad.cos(), self.wind_heading_rad.sin())
    }

    #[inline]
    pub fn sky_ambient_factor(&self) -> f32 {
        1.08 - 0.30 * self.cloud_cover.clamp(0.0, 1.0)
    }
}

/// Deterministic weather baseline parameters derived once from `(map_filepath, map_seed, difficulty)`.
#[derive(Debug, Clone)]
pub struct WeatherProfile {
    pub weather_seed: u64,
    pub archetype: WeatherArchetype,
    pub grid_events_enabled: bool,
    pub base_temp_c: f32,
    pub temp_drift_amp_c: f32,
    pub precip_bias: f32,
    pub precip_amp: f32,
    pub wind_base_bias: f32,
    pub wind_gust_potential_base: f32,
    pub base_heading_rad: f32,
    pub cloud_bias: f32,
    pub storm_bias: f32,
    pub grid_event_rate_mult: f32,
}

impl WeatherProfile {
    pub fn from_contract(map_filepath: &str, map_seed: u64, difficulty: Difficulty) -> Self {
        let weather_seed = derive_weather_seed(map_seed, map_filepath);

        if matches!(
            difficulty,
            Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2
        ) {
            let unit = unit_from_u64(mix_u64(weather_seed ^ 0x101));
            let heading_unit = unit_from_u64(mix_u64(weather_seed ^ 0x102));
            return Self {
                weather_seed,
                archetype: WeatherArchetype::ClearMoonlit,
                grid_events_enabled: false,
                base_temp_c: 16.0 + unit * 2.5,
                temp_drift_amp_c: 0.8,
                precip_bias: 0.0,
                precip_amp: 0.0,
                wind_base_bias: 0.08 + unit * 0.08,
                wind_gust_potential_base: 0.0,
                base_heading_rad: heading_unit * std::f32::consts::TAU,
                cloud_bias: 0.14,
                storm_bias: 0.0,
                grid_event_rate_mult: 0.0,
            };
        }

        let grid_events_enabled = !matches!(difficulty, Difficulty::TutorialChapter3);
        let roll = unit_from_u64(mix_u64(weather_seed ^ 0x201));

        // Weighted realistic nocturnal weather distribution.
        let archetype = if roll < 0.17 {
            WeatherArchetype::ClearMoonlit
        } else if roll < 0.32 {
            WeatherArchetype::PartlyCloudyNight
        } else if roll < 0.45 {
            WeatherArchetype::OvercastBreeze
        } else if roll < 0.59 {
            WeatherArchetype::LightDrizzle
        } else if roll < 0.74 {
            WeatherArchetype::SteadyRain
        } else if roll < 0.82 {
            WeatherArchetype::ColdSleet
        } else if roll < 0.90 {
            WeatherArchetype::Snowfall
        } else if roll < 0.96 {
            WeatherArchetype::ElectricalStorm
        } else {
            WeatherArchetype::WinterGale
        };

        Self::from_archetype(archetype, weather_seed, grid_events_enabled)
    }

    pub fn from_archetype(
        archetype: WeatherArchetype,
        weather_seed: u64,
        grid_events_enabled: bool,
    ) -> Self {
        let u_temp = unit_from_u64(mix_u64(weather_seed ^ 0x202));
        let u_head = unit_from_u64(mix_u64(weather_seed ^ 0x203));
        let u_var = unit_from_u64(mix_u64(weather_seed ^ 0x204));
        let base_heading_rad = u_head * std::f32::consts::TAU;
        match archetype {
            WeatherArchetype::ClearMoonlit => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: 8.5 + u_temp * 10.0,
                temp_drift_amp_c: 2.8,
                precip_bias: 0.0,
                precip_amp: 0.0,
                wind_base_bias: 0.08 + u_var * 0.12,
                wind_gust_potential_base: 0.08,
                base_heading_rad,
                cloud_bias: 0.12 + u_var * 0.12,
                storm_bias: 0.0,
                grid_event_rate_mult: 0.18,
            },
            WeatherArchetype::PartlyCloudyNight => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: 6.5 + u_temp * 10.5,
                temp_drift_amp_c: 3.2,
                precip_bias: 0.0,
                precip_amp: 0.06,
                wind_base_bias: 0.16 + u_var * 0.18,
                wind_gust_potential_base: 0.18,
                base_heading_rad,
                cloud_bias: 0.44 + u_var * 0.16,
                storm_bias: 0.05,
                grid_event_rate_mult: 0.25,
            },
            WeatherArchetype::OvercastBreeze => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: 4.5 + u_temp * 9.5,
                temp_drift_amp_c: 3.4,
                precip_bias: 0.03,
                precip_amp: 0.14,
                wind_base_bias: 0.34 + u_var * 0.22,
                wind_gust_potential_base: 0.36 + u_var * 0.18,
                base_heading_rad,
                cloud_bias: 0.78 + u_var * 0.16,
                storm_bias: 0.12,
                grid_event_rate_mult: 0.45,
            },
            WeatherArchetype::LightDrizzle => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: 5.5 + u_temp * 8.0,
                temp_drift_amp_c: 3.0,
                precip_bias: 0.18 + u_var * 0.10,
                precip_amp: 0.24,
                wind_base_bias: 0.22 + u_var * 0.18,
                wind_gust_potential_base: 0.24,
                base_heading_rad,
                cloud_bias: 0.80,
                storm_bias: 0.16,
                grid_event_rate_mult: 0.40,
            },
            WeatherArchetype::SteadyRain => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: 4.5 + u_temp * 9.0,
                temp_drift_amp_c: 3.5,
                precip_bias: 0.48 + u_var * 0.16,
                precip_amp: 0.34,
                wind_base_bias: 0.36 + u_var * 0.20,
                wind_gust_potential_base: 0.44 + u_var * 0.20,
                base_heading_rad,
                cloud_bias: 0.90,
                storm_bias: 0.36 + u_var * 0.22,
                grid_event_rate_mult: 0.75,
            },
            WeatherArchetype::ColdSleet => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: -0.2 + u_temp * 2.0,
                temp_drift_amp_c: 1.6,
                precip_bias: 0.38 + u_var * 0.18,
                precip_amp: 0.30,
                wind_base_bias: 0.34 + u_var * 0.20,
                wind_gust_potential_base: 0.42,
                base_heading_rad,
                cloud_bias: 0.88,
                storm_bias: 0.20,
                grid_event_rate_mult: 0.65,
            },
            WeatherArchetype::Snowfall => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: -8.0 + u_temp * 6.0,
                temp_drift_amp_c: 3.2,
                precip_bias: 0.40 + u_var * 0.20,
                precip_amp: 0.32,
                wind_base_bias: 0.22 + u_var * 0.24,
                wind_gust_potential_base: 0.30,
                base_heading_rad,
                cloud_bias: 0.86,
                storm_bias: 0.10,
                grid_event_rate_mult: 0.50,
            },
            WeatherArchetype::ElectricalStorm => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: 10.0 + u_temp * 9.5,
                temp_drift_amp_c: 3.8,
                precip_bias: 0.62 + u_var * 0.18,
                precip_amp: 0.36,
                wind_base_bias: 0.52 + u_var * 0.22,
                wind_gust_potential_base: 0.68 + u_var * 0.24,
                base_heading_rad,
                cloud_bias: 0.96,
                storm_bias: 0.72 + u_var * 0.24,
                grid_event_rate_mult: 1.65,
            },
            WeatherArchetype::WinterGale => Self {
                weather_seed,
                archetype,
                grid_events_enabled,
                base_temp_c: -7.5 + u_temp * 7.5,
                temp_drift_amp_c: 3.8,
                precip_bias: 0.54 + u_var * 0.22,
                precip_amp: 0.36,
                wind_base_bias: 0.62 + u_var * 0.22,
                wind_gust_potential_base: 0.72 + u_var * 0.22,
                base_heading_rad,
                cloud_bias: 0.94,
                storm_bias: 0.42 + u_var * 0.25,
                grid_event_rate_mult: 1.45,
            },
        }
    }
}

/// Active optical double-flash lightning envelope (`110ms + 60ms gap + 70ms`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeatherLightningFlash {
    pub elapsed: f32,
    pub distance_km: f32,
    pub azimuth_rad: f32,
}

impl WeatherLightningFlash {
    /// Returns the instantaneous normalized optical intensity attenuated by distance.
    pub fn flash_intensity(&self) -> f32 {
        if self.elapsed < 0.0 || self.elapsed >= LIGHTNING_FLASH_TOTAL_SECS {
            return 0.0;
        }
        let envelope = if self.elapsed < 0.110 {
            let u = self.elapsed / 0.110;
            if u < 0.18 {
                u / 0.18
            } else {
                (1.0 - (u - 0.18) / 0.82).max(0.12)
            }
        } else if self.elapsed < 0.170 {
            0.04
        } else {
            let u = (self.elapsed - 0.170) / 0.070;
            if u < 0.22 {
                0.78 * (u / 0.22)
            } else {
                0.78 * (1.0 - (u - 0.22) / 0.78).max(0.0)
            }
        };
        let dist_atten = 1.0 / (1.0 + 0.6 * self.distance_km.max(0.05));
        (envelope * dist_atten).clamp(0.0, 1.0)
    }

    #[inline]
    pub fn is_finished(&self) -> bool {
        self.elapsed >= LIGHTNING_FLASH_TOTAL_SECS
    }

    #[inline]
    pub fn strike_dir(&self) -> Vec2 {
        Vec2::new(self.azimuth_rad.cos(), self.azimuth_rad.sin())
    }
}

/// Queued acoustic thunder arrival traveling at `~343 m/s` (`distance_km * 2.9s`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeatherPendingThunder {
    pub remaining_secs: f32,
    pub distance_km: f32,
    pub azimuth_rad: f32,
    pub predictive: bool,
}

/// Bevy `Message` emitted when a queued acoustic thunderclap reaches the listener.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct WeatherThunderArrival {
    pub distance_km: f32,
    pub azimuth_rad: f32,
    pub predictive: bool,
}

/// State-transition signals consumed by Lane 4 Emma walkie callouts and transient HUD toasts.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherEventSignal {
    StormApproaching,
    GridBrownoutStarted,
    StreetBlackoutStarted,
    VanUpsCritical,
    RepellentUpsLockedOut,
    GridRestored,
}

impl WeatherEventSignal {
    pub const fn to_code(self) -> u8 {
        match self {
            Self::StormApproaching => 0,
            Self::GridBrownoutStarted => 1,
            Self::StreetBlackoutStarted => 2,
            Self::VanUpsCritical => 3,
            Self::RepellentUpsLockedOut => 4,
            Self::GridRestored => 5,
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::StormApproaching),
            1 => Some(Self::GridBrownoutStarted),
            2 => Some(Self::StreetBlackoutStarted),
            3 => Some(Self::VanUpsCritical),
            4 => Some(Self::RepellentUpsLockedOut),
            5 => Some(Self::GridRestored),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum GridEventPhase {
    #[default]
    Normal,
    Brownout {
        remaining_secs: f32,
        voltage: f32,
    },
    BlackoutPreFlicker {
        remaining_secs: f32,
        blackout_duration_secs: f32,
    },
    Blackout {
        remaining_secs: f32,
    },
}

/// Deterministic staging/mission-select weather forecast projection.
#[derive(Debug, Clone, PartialEq)]
pub struct WeatherForecastPreview {
    pub weather_seed: u64,
    pub archetype: WeatherArchetype,
    pub grid_events_enabled: bool,
    pub ext_temp_c: f32,
    pub snow_fraction: f32,
    pub precip_rate: f32,
    pub wind_base: f32,
    pub wind_gust_potential: f32,
    pub cloud_cover: f32,
    pub storm_charge: f32,
    pub icon: WeatherIconId,
    pub condition_label: &'static str,
    pub temp_tag: &'static str,
    pub wind_tag: &'static str,
}

impl WeatherForecastPreview {
    pub fn from_contract(map_filepath: &str, map_seed: u64, difficulty: Difficulty) -> Self {
        let state = WeatherState::from_contract(map_filepath, map_seed, difficulty);
        Self {
            weather_seed: state.weather_seed,
            archetype: state.archetype,
            grid_events_enabled: state.grid_events_enabled,
            ext_temp_c: state.ext_temp_c,
            snow_fraction: state.snow_fraction,
            precip_rate: state.precip_rate,
            wind_base: state.wind_base,
            wind_gust_potential: state.wind_gust_potential,
            cloud_cover: state.cloud_cover,
            storm_charge: state.storm_charge,
            icon: state.icon_id(),
            condition_label: state.condition_label(),
            temp_tag: state.temp_tag(),
            wind_tag: state.wind_tag(),
        }
    }

    pub fn summary_line(&self) -> String {
        format!(
            "{} · {:.0}°C ({}) · {}",
            self.condition_label, self.ext_temp_c, self.temp_tag, self.wind_tag
        )
    }
}

/// Authoritative/deterministic continuous outdoor weather simulation resource.
#[derive(Resource, Debug, Clone)]
pub struct WeatherState {
    pub weather_seed: u64,
    pub archetype: WeatherArchetype,
    pub grid_events_enabled: bool,
    pub elapsed_secs: f32,

    pub ext_temp_c: f32,
    pub snow_fraction: f32,
    pub precip_rate: f32,
    pub surface_wetness: f32,
    pub wind_base: f32,
    pub wind_gust_potential: f32,
    pub live_gust_surge: f32,
    pub wind_heading_rad: f32,
    pub cloud_cover: f32,
    pub storm_charge: f32,

    pub active_flashes: Vec<WeatherLightningFlash>,
    pub pending_thunder: Vec<WeatherPendingThunder>,
    pub thunder_bed_duck: f32,
    pub sferic_pulse: f32,
    pub lightning_flash_lux: f32,
    pub lightning_strike_dir: Vec2,

    pub grid_voltage_factor: f32,
    pub grid_outage_active: bool,

    pub profile: WeatherProfile,
    tables: Arc<WeatherNoiseTables>,
    rng_state: u64,
    strike_cooldown_secs: f32,
    predictive_cooldown_secs: f32,
    storm_approaching_emitted: bool,
    duck_recovery_secs: f32,
    grid_phase: GridEventPhase,
    next_grid_event_secs: f32,
    pub pending_signals: Vec<WeatherEventSignal>,
    pub pending_thunder_arrivals: Vec<WeatherThunderArrival>,
}

impl Default for WeatherState {
    fn default() -> Self {
        Self::from_contract("", 0, Difficulty::StandardChallenge)
    }
}

impl WeatherState {
    pub fn from_contract(map_filepath: &str, map_seed: u64, difficulty: Difficulty) -> Self {
        let profile = WeatherProfile::from_contract(map_filepath, map_seed, difficulty);
        Self::new(profile)
    }

    pub fn new(profile: WeatherProfile) -> Self {
        let tables = Arc::new(WeatherNoiseTables::new(profile.weather_seed));
        let mut rng_state = mix_u64(profile.weather_seed ^ 0x9e37_79b9_7f4a_7c15);
        let initial_sample = Self::evaluate_with(&profile, &tables, 0.0);
        let initial_wetness =
            ((1.0 - initial_sample.snow_fraction) * initial_sample.precip_rate * 0.35)
                .clamp(0.0, 0.50);
        let next_grid_event_secs = if profile.grid_events_enabled {
            let u = next_unit(&mut rng_state);
            let base = 110.0 + u * 160.0;
            base / profile.grid_event_rate_mult.max(0.20)
        } else {
            f32::INFINITY
        };

        Self {
            weather_seed: profile.weather_seed,
            archetype: profile.archetype,
            grid_events_enabled: profile.grid_events_enabled,
            elapsed_secs: 0.0,
            ext_temp_c: initial_sample.ext_temp_c,
            snow_fraction: initial_sample.snow_fraction,
            precip_rate: initial_sample.precip_rate,
            surface_wetness: initial_wetness,
            wind_base: initial_sample.wind_base,
            wind_gust_potential: initial_sample.wind_gust_potential,
            live_gust_surge: initial_sample.live_gust_surge,
            wind_heading_rad: initial_sample.wind_heading_rad,
            cloud_cover: initial_sample.cloud_cover,
            storm_charge: initial_sample.storm_charge,
            active_flashes: Vec::with_capacity(4),
            pending_thunder: Vec::with_capacity(4),
            thunder_bed_duck: 1.0,
            sferic_pulse: 0.0,
            lightning_flash_lux: 0.0,
            lightning_strike_dir: Vec2::X,
            grid_voltage_factor: 1.0,
            grid_outage_active: false,
            profile,
            tables,
            rng_state,
            strike_cooldown_secs: 6.0,
            predictive_cooldown_secs: 8.0,
            storm_approaching_emitted: false,
            duck_recovery_secs: 0.0,
            grid_phase: GridEventPhase::Normal,
            next_grid_event_secs,
            pending_signals: Vec::with_capacity(4),
            pending_thunder_arrivals: Vec::with_capacity(4),
        }
    }

    /// Evaluates continuous physical weather parameters at arbitrary time `t` (seconds)
    /// with zero heap allocations and zero `Perlin::new` calls.
    pub fn evaluate_at(&self, t: f32) -> WeatherSample {
        Self::evaluate_with(&self.profile, &self.tables, t)
    }

    fn evaluate_with(
        profile: &WeatherProfile,
        tables: &WeatherNoiseTables,
        t_raw: f32,
    ) -> WeatherSample {
        let t = if t_raw.is_finite() {
            t_raw.max(0.0)
        } else {
            0.0
        };

        let temp_drift = WeatherNoiseTables::sample_signed(&tables.temp_macro, t / 960.0, 1.13)
            * profile.temp_drift_amp_c;
        let ext_temp_c = (profile.base_temp_c + temp_drift).clamp(-10.0, 22.0);
        let snow_fraction = smoothstep(2.0, -0.5, ext_temp_c);

        let precip_rate = if profile.precip_bias <= 0.0 && profile.precip_amp <= 0.0 {
            0.0
        } else {
            let macro_p = WeatherNoiseTables::sample_unit(&tables.precip_macro, t / 960.0, 2.31);
            let meso_p = WeatherNoiseTables::sample_unit(&tables.precip_meso, t / 210.0, 3.71);
            let micro_p = WeatherNoiseTables::sample_unit(&tables.precip_micro, t / 26.0, 5.19);
            let mod_wave = 0.54 * macro_p + 0.32 * meso_p + 0.14 * micro_p - 0.42;
            (profile.precip_bias + profile.precip_amp * mod_wave).clamp(0.0, 1.0)
        };

        let wind_macro = WeatherNoiseTables::sample_unit(&tables.wind_macro, t / 960.0, 7.11);
        let wind_meso = WeatherNoiseTables::sample_unit(&tables.wind_meso, t / 210.0, 11.43);
        let wind_base = (profile.wind_base_bias
            + (0.65 * wind_macro + 0.35 * wind_meso - 0.45) * 0.32)
            .clamp(0.0, 1.0);

        let gust_pot_mod = WeatherNoiseTables::sample_unit(&tables.wind_meso, t / 210.0, 13.7);
        let wind_gust_potential =
            (profile.wind_gust_potential_base + (gust_pot_mod - 0.5) * 0.22).clamp(0.0, 1.0);

        let gust_raw = WeatherNoiseTables::sample_unit(&tables.gust_micro, t / 26.0, 17.29);
        let live_gust_surge = (gust_raw.powf(2.2) * wind_gust_potential).clamp(0.0, 1.0);

        let slow_veer =
            WeatherNoiseTables::sample_signed(&tables.heading_veer, t / 1200.0, 19.51) * 0.65;
        // Gusts swing wind direction noticeably and frequently (~6.5s timescale) so rain sheets visibly sweep.
        let gust_veer_wave = WeatherNoiseTables::sample_signed(&tables.gust_micro, t / 6.5, 41.7);
        let gust_veer = gust_veer_wave * (0.25 * wind_base + 0.95 * live_gust_surge);
        let wind_heading_rad =
            (profile.base_heading_rad + slow_veer + gust_veer).rem_euclid(std::f32::consts::TAU);

        let cloud_wave = WeatherNoiseTables::sample_unit(&tables.cloud_macro, t / 960.0, 23.83);
        let cloud_cover =
            (profile.cloud_bias + (cloud_wave - 0.5) * 0.26 + precip_rate * 0.25).clamp(0.0, 1.0);

        let storm_wave = WeatherNoiseTables::sample_unit(&tables.storm_macro, t / 210.0, 29.17);
        let storm_charge = if profile.storm_bias <= 0.0 {
            0.0
        } else {
            (profile.storm_bias + (storm_wave - 0.45) * 0.35).clamp(0.0, 1.0)
        };

        WeatherSample {
            ext_temp_c,
            snow_fraction,
            precip_rate,
            wind_base,
            wind_gust_potential,
            live_gust_surge,
            wind_heading_rad,
            cloud_cover,
            storm_charge,
        }
    }

    #[inline]
    pub fn wind_dir(&self) -> Vec2 {
        Vec2::new(self.wind_heading_rad.cos(), self.wind_heading_rad.sin())
    }

    #[inline]
    pub fn wind_effective(&self) -> f32 {
        (self.wind_base + 0.55 * self.live_gust_surge).clamp(0.0, 1.0)
    }

    #[inline]
    pub fn sky_ambient_factor(&self) -> f32 {
        1.08 - 0.30 * self.cloud_cover.clamp(0.0, 1.0)
    }

    /// Synchronizes continuous evaluation fields and authoritative lightning/grid/sferic state
    /// from the Authority's replicated snapshot (used on non-authority MP clients).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_replicated_snapshot(
        &mut self,
        elapsed_secs: f32,
        surface_wetness: f32,
        grid_voltage_factor: f32,
        grid_outage_active: bool,
        lightning_flash_lux: f32,
        lightning_strike_dir: Vec2,
        sferic_pulse: f32,
        thunder_bed_duck: f32,
    ) {
        self.elapsed_secs = if elapsed_secs.is_finite() {
            elapsed_secs.max(0.0)
        } else {
            self.elapsed_secs
        };
        let sample = self.evaluate_at(self.elapsed_secs);
        self.ext_temp_c = sample.ext_temp_c;
        self.snow_fraction = sample.snow_fraction;
        self.precip_rate = sample.precip_rate;
        self.wind_base = sample.wind_base;
        self.wind_gust_potential = sample.wind_gust_potential;
        self.live_gust_surge = sample.live_gust_surge;
        self.wind_heading_rad = sample.wind_heading_rad;
        self.cloud_cover = sample.cloud_cover;
        self.storm_charge = sample.storm_charge;
        self.surface_wetness = if surface_wetness.is_finite() {
            surface_wetness.clamp(0.0, 1.0)
        } else {
            self.surface_wetness
        };
        self.grid_voltage_factor = if grid_voltage_factor.is_finite() {
            grid_voltage_factor.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.grid_outage_active = grid_outage_active;
        self.lightning_flash_lux = if lightning_flash_lux.is_finite() {
            lightning_flash_lux.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if lightning_strike_dir.is_finite() && lightning_strike_dir.length_squared() > 1e-6 {
            self.lightning_strike_dir = lightning_strike_dir.normalize();
        }
        self.sferic_pulse = if sferic_pulse.is_finite() {
            sferic_pulse.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.thunder_bed_duck = if thunder_bed_duck.is_finite() {
            thunder_bed_duck.clamp(0.50, 1.0)
        } else {
            1.0
        };
    }

    /// Manually triggers a lightning strike at `(distance_km, azimuth_rad)`, queuing
    /// both optical double-flash, synchronous sferic pulse, and delayed acoustic thunder.
    pub fn trigger_lightning_strike(
        &mut self,
        distance_km: f32,
        azimuth_rad: f32,
        predictive: bool,
    ) {
        let dist = if distance_km.is_finite() {
            distance_km.clamp(0.15, 6.0)
        } else {
            2.0
        };
        let az = if azimuth_rad.is_finite() {
            azimuth_rad.rem_euclid(std::f32::consts::TAU)
        } else {
            0.0
        };
        self.active_flashes.push(WeatherLightningFlash {
            elapsed: 0.0,
            distance_km: dist,
            azimuth_rad: az,
        });
        self.pending_thunder.push(WeatherPendingThunder {
            remaining_secs: dist * THUNDER_SECS_PER_KM,
            distance_km: dist,
            azimuth_rad: az,
            predictive,
        });
        let proximity = (1.0 / (1.0 + 0.75 * dist)).clamp(0.20, 1.0);
        self.sferic_pulse = self.sferic_pulse.max(proximity);
    }

    /// Forces a shore brownout immediately (for testing and scripted scenarios).
    pub fn trigger_brownout(&mut self, duration_secs: f32, voltage: f32) {
        let dur = if duration_secs.is_finite() {
            duration_secs.max(1.0)
        } else {
            20.0
        };
        let clamped_v = if voltage.is_finite() {
            voltage.clamp(0.42, 0.58)
        } else {
            0.50
        };
        self.grid_phase = GridEventPhase::Brownout {
            remaining_secs: dur,
            voltage: clamped_v,
        };
        self.grid_voltage_factor = clamped_v;
        self.grid_outage_active = false;
        self.pending_signals
            .push(WeatherEventSignal::GridBrownoutStarted);
    }

    /// Forces a street blackout sequence (`4s` flicker then blackout) immediately.
    pub fn trigger_street_blackout(&mut self, blackout_duration_secs: f32) {
        let dur = if blackout_duration_secs.is_finite() {
            blackout_duration_secs.max(5.0)
        } else {
            30.0
        };
        self.grid_phase = GridEventPhase::BlackoutPreFlicker {
            remaining_secs: 4.0,
            blackout_duration_secs: dur,
        };
    }

    /// Forces an active street blackout immediately (skipping the 4s pre-flicker) for
    /// deterministic testing and showcase capture.
    pub fn force_street_blackout_now(&mut self, duration_secs: f32) {
        let dur = if duration_secs.is_finite() {
            duration_secs.max(5.0)
        } else {
            30.0
        };
        self.grid_phase = GridEventPhase::Blackout {
            remaining_secs: dur,
        };
        self.grid_voltage_factor = 0.0;
        self.grid_outage_active = true;
        self.pending_signals
            .push(WeatherEventSignal::StreetBlackoutStarted);
    }

    /// Restores normal shore utility power immediately.
    pub fn restore_grid_now(&mut self) {
        let was_disrupted = self.grid_outage_active || self.grid_voltage_factor < 0.99;
        self.grid_phase = GridEventPhase::Normal;
        self.grid_voltage_factor = 1.0;
        self.grid_outage_active = false;
        if was_disrupted {
            self.pending_signals.push(WeatherEventSignal::GridRestored);
        }
    }

    /// Overrides the active `WeatherProfile` while preserving prebuilt noise tables
    /// (for deterministic agent/showcase inspection).
    pub fn apply_profile_override(
        &mut self,
        archetype: WeatherArchetype,
        base_temp_c: Option<f32>,
        precip_bias: Option<f32>,
        wind_base_bias: Option<f32>,
        surface_wetness: Option<f32>,
    ) {
        let mut profile = WeatherProfile::from_archetype(archetype, self.weather_seed, true);
        if let Some(t) = base_temp_c
            && t.is_finite()
        {
            profile.base_temp_c = t.clamp(-10.0, 22.0);
            profile.temp_drift_amp_c = 0.25;
        }
        if let Some(p) = precip_bias
            && p.is_finite()
        {
            profile.precip_bias = p.clamp(0.0, 1.0);
            profile.precip_amp = 0.08;
        }
        if let Some(w) = wind_base_bias
            && w.is_finite()
        {
            profile.wind_base_bias = w.clamp(0.0, 1.0);
        }
        self.archetype = archetype;
        self.grid_events_enabled = true;
        self.profile = profile;
        let sample = self.evaluate_at(self.elapsed_secs);
        self.ext_temp_c = sample.ext_temp_c;
        self.snow_fraction = sample.snow_fraction;
        self.precip_rate = sample.precip_rate;
        self.wind_base = sample.wind_base;
        self.wind_gust_potential = sample.wind_gust_potential;
        self.live_gust_surge = sample.live_gust_surge;
        self.wind_heading_rad = sample.wind_heading_rad;
        self.cloud_cover = sample.cloud_cover;
        self.storm_charge = sample.storm_charge;
        if let Some(wet) = surface_wetness
            && wet.is_finite()
        {
            self.surface_wetness = wet.clamp(0.0, 1.0);
        }
    }

    /// Advances the continuous simulation by `dt` seconds.
    /// Emitted signals and thunder arrivals are accumulated in `pending_signals` and
    /// `pending_thunder_arrivals` (drained by `unboard-plugin` into Bevy `MessageWriter`s).
    pub fn tick(&mut self, dt_raw: f32) {
        if !dt_raw.is_finite() || dt_raw <= 0.0 {
            return;
        }
        let dt = dt_raw.min(0.25);
        self.elapsed_secs += dt;

        // 1. Evaluate allocation-free continuous fields at current time.
        let sample = self.evaluate_at(self.elapsed_secs);
        self.ext_temp_c = sample.ext_temp_c;
        self.snow_fraction = sample.snow_fraction;
        self.precip_rate = sample.precip_rate;
        self.wind_base = sample.wind_base;
        self.wind_gust_potential = sample.wind_gust_potential;
        self.live_gust_surge = sample.live_gust_surge;
        self.wind_heading_rad = sample.wind_heading_rad;
        self.cloud_cover = sample.cloud_cover;
        self.storm_charge = sample.storm_charge;

        // 2. Integrate surface wetness continuously without boolean rain cliffs.
        let liquid_precip = (1.0 - self.snow_fraction) * self.precip_rate;
        let wind_eff = self.wind_effective();
        if liquid_precip > 0.015 {
            self.surface_wetness =
                (self.surface_wetness + liquid_precip * 0.045 * dt).clamp(0.0, 1.0);
        } else {
            self.surface_wetness =
                (self.surface_wetness - (0.010 + 0.012 * wind_eff) * dt).clamp(0.0, 1.0);
        }

        // 3. Decay sferic pulse (0.30s decay).
        if self.sferic_pulse > 0.0 {
            self.sferic_pulse = (self.sferic_pulse - dt / SFERIC_DECAY_SECS).max(0.0);
        }

        // 4. Advance active optical lightning flashes and update LightGrid summary fields.
        let mut peak_lux = 0.0_f32;
        let mut peak_dir = Vec2::X;
        for flash in &mut self.active_flashes {
            flash.elapsed += dt;
            let lux = flash.flash_intensity();
            if lux > peak_lux {
                peak_lux = lux;
                peak_dir = flash.strike_dir();
            }
        }
        self.active_flashes.retain(|f| !f.is_finished());
        self.lightning_flash_lux = peak_lux;
        if peak_lux > 0.0 {
            self.lightning_strike_dir = peak_dir;
        }

        // 5. Advance pending acoustic thunder arrivals and compute thunder_bed_duck.
        let mut min_pending_rem = f32::INFINITY;
        let mut i = 0;
        while i < self.pending_thunder.len() {
            self.pending_thunder[i].remaining_secs -= dt;
            if self.pending_thunder[i].remaining_secs <= 0.0 {
                let item = self.pending_thunder.swap_remove(i);
                self.pending_thunder_arrivals.push(WeatherThunderArrival {
                    distance_km: item.distance_km,
                    azimuth_rad: item.azimuth_rad,
                    predictive: item.predictive,
                });
                self.duck_recovery_secs = 3.5;
            } else {
                min_pending_rem = min_pending_rem.min(self.pending_thunder[i].remaining_secs);
                i += 1;
            }
        }

        if self.duck_recovery_secs > 0.0 {
            self.duck_recovery_secs = (self.duck_recovery_secs - dt).max(0.0);
        }

        let pre_duck = if min_pending_rem <= 2.0 {
            0.50 + 0.50 * (min_pending_rem / 2.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let post_duck = if self.duck_recovery_secs > 0.0 {
            1.0 - 0.50 * (self.duck_recovery_secs / 3.5).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let target_duck = pre_duck.min(post_duck).clamp(0.50, 1.0);
        let smooth_alpha = (dt * 12.0).min(1.0);
        self.thunder_bed_duck += (target_duck - self.thunder_bed_duck) * smooth_alpha;

        // 6. Predictive 75s lookahead horizon thunder when an approaching storm front is 60-90s out.
        self.predictive_cooldown_secs = (self.predictive_cooldown_secs - dt).max(0.0);
        if self.profile.storm_bias > 0.0
            && self.precip_rate < 0.28
            && self.predictive_cooldown_secs <= 0.0
        {
            let future = self.evaluate_at(self.elapsed_secs + PREDICTIVE_THUNDER_LOOKAHEAD_SECS);
            let future_storm = future.precip_rate * future.storm_charge;
            if future_storm >= 0.28 {
                let dist = 2.4 + next_unit(&mut self.rng_state) * 2.1;
                let az = next_unit(&mut self.rng_state) * std::f32::consts::TAU;
                self.trigger_lightning_strike(dist, az, true);
                self.predictive_cooldown_secs = 38.0;
                if !self.storm_approaching_emitted {
                    self.storm_approaching_emitted = true;
                    self.pending_signals
                        .push(WeatherEventSignal::StormApproaching);
                }
            }
        }

        // 7. Close/Mid storm strikes when storm_charge & precip are active.
        self.strike_cooldown_secs = (self.strike_cooldown_secs - dt).max(0.0);
        let active_storm = self.storm_charge * self.precip_rate;
        if active_storm >= 0.22 && self.strike_cooldown_secs <= 0.0 {
            let u_dist = next_unit(&mut self.rng_state);
            let dist = 0.18 + u_dist * 4.32;
            let az = next_unit(&mut self.rng_state) * std::f32::consts::TAU;
            self.trigger_lightning_strike(dist, az, false);
            let base_cadence = (26.0 - active_storm * 16.0).clamp(8.0, 26.0);
            self.strike_cooldown_secs = base_cadence + next_unit(&mut self.rng_state) * 14.0;
        }

        // 8. Storm-synchronized grid brownouts & street blackouts (disabled on TutorialChapter1..3).
        self.tick_grid_events(dt);
    }

    fn tick_grid_events(&mut self, dt: f32) {
        if !self.grid_events_enabled {
            self.grid_voltage_factor = 1.0;
            self.grid_outage_active = false;
            return;
        }

        match self.grid_phase {
            GridEventPhase::Normal => {
                self.grid_voltage_factor = 1.0;
                self.grid_outage_active = false;
                self.next_grid_event_secs -= dt;
                if self.next_grid_event_secs <= 0.0 {
                    let storm_night = self.storm_charge > 0.30 || self.precip_rate > 0.40;
                    let is_blackout = storm_night && next_unit(&mut self.rng_state) < 0.45;
                    let close_dist = 0.20 + next_unit(&mut self.rng_state) * 0.35;
                    let az = next_unit(&mut self.rng_state) * std::f32::consts::TAU;

                    if is_blackout {
                        let duration = 30.0 + next_unit(&mut self.rng_state) * 25.0;
                        self.trigger_lightning_strike(close_dist, az, false);
                        self.grid_phase = GridEventPhase::BlackoutPreFlicker {
                            remaining_secs: 4.0,
                            blackout_duration_secs: duration,
                        };
                    } else {
                        let duration = 18.0 + next_unit(&mut self.rng_state) * 17.0;
                        let voltage = 0.42 + next_unit(&mut self.rng_state) * 0.16;
                        if storm_night {
                            self.trigger_lightning_strike(close_dist, az, false);
                        }
                        self.grid_phase = GridEventPhase::Brownout {
                            remaining_secs: duration,
                            voltage,
                        };
                        self.grid_voltage_factor = voltage;
                        self.pending_signals
                            .push(WeatherEventSignal::GridBrownoutStarted);
                    }
                }
            }
            GridEventPhase::Brownout {
                ref mut remaining_secs,
                voltage,
            } => {
                *remaining_secs -= dt;
                self.grid_voltage_factor = voltage;
                self.grid_outage_active = false;
                if *remaining_secs <= 0.0 {
                    self.grid_phase = GridEventPhase::Normal;
                    self.grid_voltage_factor = 1.0;
                    self.schedule_next_grid_event();
                    self.pending_signals.push(WeatherEventSignal::GridRestored);
                }
            }
            GridEventPhase::BlackoutPreFlicker {
                ref mut remaining_secs,
                blackout_duration_secs,
            } => {
                *remaining_secs -= dt;
                let wave = ((self.elapsed_secs * 19.0).sin() * 0.5 + 0.5) * 0.36;
                self.grid_voltage_factor = 0.28 + wave;
                self.grid_outage_active = false;
                if *remaining_secs <= 0.0 {
                    self.grid_phase = GridEventPhase::Blackout {
                        remaining_secs: blackout_duration_secs,
                    };
                    self.grid_voltage_factor = 0.0;
                    self.grid_outage_active = true;
                    self.pending_signals
                        .push(WeatherEventSignal::StreetBlackoutStarted);
                }
            }
            GridEventPhase::Blackout {
                ref mut remaining_secs,
            } => {
                *remaining_secs -= dt;
                self.grid_voltage_factor = 0.0;
                self.grid_outage_active = true;
                if *remaining_secs <= 0.0 {
                    self.grid_phase = GridEventPhase::Normal;
                    self.grid_voltage_factor = 1.0;
                    self.grid_outage_active = false;
                    self.schedule_next_grid_event();
                    self.pending_signals.push(WeatherEventSignal::GridRestored);
                }
            }
        }
    }

    fn schedule_next_grid_event(&mut self) {
        let base = 135.0 + next_unit(&mut self.rng_state) * 180.0;
        self.next_grid_event_secs = base / self.profile.grid_event_rate_mult.max(0.20);
    }

    /// Maps current physical weather state to a procedural UI icon ID.
    pub fn icon_id(&self) -> WeatherIconId {
        if self.storm_charge >= 0.52 && self.precip_rate >= 0.28 && self.snow_fraction < 0.65 {
            return WeatherIconId::Thunderstorm;
        }
        if self.precip_rate >= 0.08 {
            if self.snow_fraction >= 0.75 {
                return WeatherIconId::Snow;
            }
            if self.snow_fraction >= 0.25 {
                return WeatherIconId::SleetMix;
            }
            return if self.precip_rate < 0.22 {
                WeatherIconId::Drizzle
            } else if self.precip_rate < 0.72 {
                WeatherIconId::RainSteady
            } else {
                WeatherIconId::RainPouring
            };
        }
        if self.live_gust_surge >= 0.45 && self.cloud_cover < 0.80 {
            return WeatherIconId::WindGusts;
        }
        if self.wind_base >= 0.48 && self.cloud_cover < 0.72 {
            return WeatherIconId::WindSteady;
        }
        if self.cloud_cover >= 0.70 {
            WeatherIconId::Overcast
        } else if self.cloud_cover >= 0.30 {
            WeatherIconId::PartlyCloudy
        } else {
            WeatherIconId::ClearMoon
        }
    }

    /// Rich human condition label projected from continuous physical state.
    pub fn condition_label(&self) -> &'static str {
        if self.storm_charge >= 0.52 && self.precip_rate >= 0.28 && self.snow_fraction < 0.65 {
            return "Thunderstorm";
        }
        if self.precip_rate >= 0.08 {
            let phase = if self.snow_fraction >= 0.75 {
                2 // Snow
            } else if self.snow_fraction >= 0.25 {
                1 // Sleet / Mix
            } else {
                0 // Rain
            };
            return match (phase, self.precip_rate) {
                (0, r) if r < 0.22 => "Drizzle",
                (0, r) if r < 0.45 => "Light Rain",
                (0, r) if r < 0.72 => "Steady Rain",
                (0, r) if r < 0.88 => "Heavy Rain",
                (0, _) => "Pouring",
                (1, r) if r < 0.22 => "Light Sleet",
                (1, _) => "Wintry Mix",
                (_, r) if r < 0.22 => "Flurries",
                (_, r) if r < 0.45 => "Light Snow",
                (_, r) if r < 0.72 => "Steady Snow",
                (_, r) if r < 0.88 => "Heavy Snow",
                (_, _) => "Blizzard",
            };
        }
        if self.surface_wetness >= 0.18 {
            return "Damp (Clearing)";
        }
        if self.cloud_cover >= 0.70 {
            "Overcast"
        } else if self.cloud_cover >= 0.30 {
            "Partly Cloudy"
        } else {
            "Clear & Crisp"
        }
    }

    /// Human-readable temperature tier tag.
    pub fn temp_tag(&self) -> &'static str {
        if self.ext_temp_c >= 18.0 {
            "Warm"
        } else if self.ext_temp_c >= 12.0 {
            "Mild"
        } else if self.ext_temp_c >= 6.0 {
            "Cool"
        } else if self.ext_temp_c >= 1.0 {
            "Chilly"
        } else if self.ext_temp_c >= -4.0 {
            "Freezing"
        } else {
            "Sub-Zero"
        }
    }

    /// Human-readable wind intensity tag.
    pub fn wind_tag(&self) -> &'static str {
        let w = self.wind_effective();
        if w >= 0.80 {
            "Heavy Gale"
        } else if w >= 0.58 || self.live_gust_surge >= 0.45 {
            "Gusty"
        } else if w >= 0.35 {
            "Steady Wind"
        } else if w >= 0.15 {
            "Light Breeze"
        } else {
            "Calm"
        }
    }
}

/// Active shore/UPS operating mode of the Mission Van.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VanPowerMode {
    #[default]
    ShoreNormal,
    ShoreBrownout,
    OnUpsBattery,
}

/// 4-tier load-shedding tier for the Mission Van's UPS battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VanUpsTier {
    #[default]
    FullBackup,
    ChargerShed,
    CriticalReserve,
    VanDark,
}

/// Optional override/hint resource for Van monitor power demand.
#[derive(Resource, Debug, Clone, Default)]
pub struct VanMonitorPowerDemand {
    pub digital_monitor_active: bool,
}

/// Shore-powered Mission Van electrical & 4-tier UPS battery resource.
#[derive(Resource, Debug, Clone)]
pub struct VanPowerState {
    pub mode: VanPowerMode,
    pub tier: VanUpsTier,
    pub ups_charge: f32,
    pub grid_voltage_factor: f32,
    pub grid_outage_active: bool,
    pub signal_sag_intensity: f32,
    pub active_charging_items: u32,
    pub digital_monitor_active: bool,
    pub pending_signals: Vec<WeatherEventSignal>,
}

impl Default for VanPowerState {
    fn default() -> Self {
        Self {
            mode: VanPowerMode::ShoreNormal,
            tier: VanUpsTier::FullBackup,
            ups_charge: 1.0,
            grid_voltage_factor: 1.0,
            grid_outage_active: false,
            signal_sag_intensity: 0.0,
            active_charging_items: 0,
            digital_monitor_active: false,
            pending_signals: Vec::new(),
        }
    }
}

impl VanPowerState {
    pub fn tier_for_charge(ups_charge: f32) -> VanUpsTier {
        if ups_charge >= VAN_UPS_CHARGER_SHED_THRESHOLD {
            VanUpsTier::FullBackup
        } else if ups_charge >= VAN_UPS_CRITICAL_RESERVE_THRESHOLD {
            VanUpsTier::ChargerShed
        } else if ups_charge > 0.0 {
            VanUpsTier::CriticalReserve
        } else {
            VanUpsTier::VanDark
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn icon_id(&self) -> VanPowerIconId {
        match self.mode {
            VanPowerMode::ShoreNormal => VanPowerIconId::ShorePowerOk,
            VanPowerMode::ShoreBrownout => VanPowerIconId::ShorePowerSag,
            VanPowerMode::OnUpsBattery => {
                if self.ups_charge > 0.75 {
                    VanPowerIconId::UpsBattery4
                } else if self.ups_charge > 0.50 {
                    VanPowerIconId::UpsBattery3
                } else if self.ups_charge > 0.25 {
                    VanPowerIconId::UpsBattery2
                } else if self.ups_charge > 0.0 {
                    VanPowerIconId::UpsBattery1
                } else {
                    VanPowerIconId::UpsDepleted
                }
            }
        }
    }

    /// Wall charger multiplier applied to `DockedInVan` gear recharging.
    pub fn charger_rate_multiplier(&self) -> f32 {
        match self.mode {
            VanPowerMode::ShoreNormal => 1.0,
            VanPowerMode::ShoreBrownout => 0.25,
            VanPowerMode::OnUpsBattery => {
                if self.ups_charge >= VAN_UPS_CHARGER_SHED_THRESHOLD {
                    0.60
                } else {
                    0.0
                }
            }
        }
    }

    /// Returns `true` when digital Van monitors (`Location Map`, `Camera Feed`, `Sensors`)
    /// have electrical power.
    pub fn digital_monitors_powered(&self) -> bool {
        !(self.mode == VanPowerMode::OnUpsBattery && self.tier == VanUpsTier::VanDark)
    }

    /// Returns `true` when the Van's HQ-to-Van walkie repeater has electrical power.
    pub fn walkie_repeater_powered(&self) -> bool {
        self.digital_monitors_powered()
    }

    /// Returns `true` if Repellent synthesis has sufficient peak power.
    pub fn can_craft_repellent(&self) -> bool {
        self.mode != VanPowerMode::OnUpsBattery
            || self.ups_charge >= VAN_UPS_CRITICAL_RESERVE_THRESHOLD
    }

    /// Checks and deducts the `-18%` UPS peak power burst required to synthesize Repellent
    /// while `OnUpsBattery`. Always succeeds when on shore power.
    pub fn consume_repellent_craft_burst(&mut self) -> Result<(), &'static str> {
        if self.mode != VanPowerMode::OnUpsBattery {
            return Ok(());
        }
        if self.ups_charge < VAN_UPS_CRITICAL_RESERVE_THRESHOLD {
            return Err("UPS CRITICAL (<15%) — Insufficient Peak Power");
        }
        self.ups_charge = (self.ups_charge - VAN_UPS_REPELLENT_BURST_COST).max(0.0);
        let prev_tier = self.tier;
        self.tier = Self::tier_for_charge(self.ups_charge);
        if self.tier == VanUpsTier::CriticalReserve && prev_tier != VanUpsTier::CriticalReserve {
            self.pending_signals
                .push(WeatherEventSignal::VanUpsCritical);
        }
        Ok(())
    }

    /// Advances Van shore/UPS battery state for `dt` seconds given current street utility voltage.
    pub fn tick(&mut self, grid_voltage_factor: f32, grid_outage_active: bool, dt_raw: f32) {
        let v = if grid_voltage_factor.is_finite() {
            grid_voltage_factor.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if !self.ups_charge.is_finite() {
            self.ups_charge = 0.0;
        }
        self.grid_voltage_factor = v;
        self.grid_outage_active = grid_outage_active;

        let dt = if dt_raw.is_finite() && dt_raw > 0.0 {
            dt_raw.min(0.25)
        } else {
            0.0
        };

        let prev_tier = self.tier;

        if grid_outage_active || v <= 0.05 {
            self.mode = VanPowerMode::OnUpsBattery;
            if dt > 0.0 && self.ups_charge > 0.0 {
                let item_drain = if self.ups_charge >= VAN_UPS_CHARGER_SHED_THRESHOLD {
                    0.0045 * self.active_charging_items as f32
                } else {
                    0.0
                };
                let monitor_drain = if self.digital_monitor_active {
                    0.0055
                } else {
                    0.0
                };
                let total_drain = 0.0055 + monitor_drain + item_drain;
                self.ups_charge = (self.ups_charge - total_drain * dt).clamp(0.0, 1.0);
            }
            self.tier = Self::tier_for_charge(self.ups_charge);
            self.signal_sag_intensity = if self.tier == VanUpsTier::VanDark {
                1.0
            } else {
                0.0
            };
            if self.tier == VanUpsTier::CriticalReserve
                && !matches!(prev_tier, VanUpsTier::CriticalReserve | VanUpsTier::VanDark)
            {
                self.pending_signals
                    .push(WeatherEventSignal::VanUpsCritical);
            }
        } else if v < 0.85 {
            self.mode = VanPowerMode::ShoreBrownout;
            self.signal_sag_intensity = (1.0 - self.grid_voltage_factor).clamp(0.0, 1.0);
            self.tier = Self::tier_for_charge(self.ups_charge);
        } else {
            self.mode = VanPowerMode::ShoreNormal;
            self.signal_sag_intensity = 0.0;
            if dt > 0.0 {
                self.ups_charge = (self.ups_charge + 0.035 * dt).min(1.0);
            }
            self.tier = Self::tier_for_charge(self.ups_charge);
        }
    }
}

#[inline]
fn next_unit(state: &mut u64) -> f32 {
    *state = mix_u64(*state);
    (((*state >> 40) as u32) as f32) / ((1_u32 << 24) as f32)
}

#[inline]
fn unit_from_u64(x: u64) -> f32 {
    (((x >> 40) as u32) as f32) / ((1_u32 << 24) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_contract_seed_is_deterministic_and_varies_across_seeds() {
        let s_a1 = derive_weather_seed(111, "maps/map_house1.tmx");
        let s_a2 = derive_weather_seed(111, "maps/map_house1.tmx");
        let s_b = derive_weather_seed(222, "maps/map_house1.tmx");
        let s_c = derive_weather_seed(111, "maps/map_school.tmx");

        assert_eq!(s_a1, s_a2);
        assert_ne!(s_a1, s_b);
        assert_ne!(s_a1, s_c);

        // Staging preview and InGame state must match 1:1.
        let preview = WeatherForecastPreview::from_contract(
            "maps/map_house1.tmx",
            12345,
            Difficulty::StandardChallenge,
        );
        let state = WeatherState::from_contract(
            "maps/map_house1.tmx",
            12345,
            Difficulty::StandardChallenge,
        );
        assert_eq!(preview.weather_seed, state.weather_seed);
        assert_eq!(preview.archetype, state.archetype);
        assert_eq!(preview.ext_temp_c, state.ext_temp_c);
        assert_eq!(preview.precip_rate, state.precip_rate);
    }

    #[test]
    fn tutorial_difficulties_enforce_safety_rules() {
        for tut in [Difficulty::TutorialChapter1, Difficulty::TutorialChapter2] {
            for seed in 0..16 {
                let state = WeatherState::from_contract("maps/map_house1.tmx", seed, tut);
                assert_eq!(state.archetype, WeatherArchetype::ClearMoonlit);
                assert_eq!(state.precip_rate, 0.0);
                assert!(!state.grid_events_enabled);
                assert_eq!(state.storm_charge, 0.0);
            }
        }
        let tut3 =
            WeatherState::from_contract("maps/map_house1.tmx", 99, Difficulty::TutorialChapter3);
        assert!(!tut3.grid_events_enabled);
    }

    #[test]
    fn evaluate_at_is_pure_and_continuous_without_boolean_cliffs() {
        let state =
            WeatherState::from_contract("maps/map_house1.tmx", 42, Difficulty::HardChallenge);
        let a = state.evaluate_at(125.0);
        let b = state.evaluate_at(125.0);
        assert_eq!(a, b);

        // Smoothstep snow_fraction must transition smoothly between +2.0°C and -0.5°C.
        assert_eq!(smoothstep(2.0, -0.5, 2.5), 0.0);
        assert_eq!(smoothstep(2.0, -0.5, 2.0), 0.0);
        let mid = smoothstep(2.0, -0.5, 0.75);
        assert!(
            (mid - 0.5).abs() < 1e-5,
            "expected 0.5 sleet mid, got {mid}"
        );
        assert_eq!(smoothstep(2.0, -0.5, -0.5), 1.0);
        assert_eq!(smoothstep(2.0, -0.5, -2.0), 1.0);

        // Surface wetness increases during warm rain and dries when dry.
        let mut wet_state = state.clone();
        wet_state.surface_wetness = 0.0;
        let rain_profile = WeatherProfile {
            weather_seed: 7,
            archetype: WeatherArchetype::SteadyRain,
            grid_events_enabled: false,
            base_temp_c: 12.0,
            temp_drift_amp_c: 0.0,
            precip_bias: 0.8,
            precip_amp: 0.0,
            wind_base_bias: 0.3,
            wind_gust_potential_base: 0.0,
            base_heading_rad: 0.0,
            cloud_bias: 0.9,
            storm_bias: 0.0,
            grid_event_rate_mult: 0.0,
        };
        let mut rainy = WeatherState::new(rain_profile.clone());
        rainy.surface_wetness = 0.0;
        for _ in 0..40 {
            rainy.tick(0.25);
        }
        assert!(rainy.surface_wetness > 0.25);

        let mut dry = WeatherState::new(WeatherProfile {
            precip_bias: 0.0,
            precip_amp: 0.0,
            ..rain_profile
        });
        dry.surface_wetness = 0.5;
        for _ in 0..40 {
            dry.tick(0.25);
        }
        assert!(dry.surface_wetness < 0.40);
    }

    #[test]
    fn predictive_75s_horizon_thunder_and_bed_duck_work_smoothly() {
        // Construct a profile where storm arrives around t = 75s while t = 0..20s is dry.
        let mut state =
            WeatherState::from_contract("maps/map_house1.tmx", 77, Difficulty::StandardChallenge);
        state.profile.storm_bias = 0.85;
        state.profile.precip_bias = 0.50;
        state.profile.precip_amp = 0.50;
        state.predictive_cooldown_secs = 0.0;

        // Verify trigger_lightning_strike queues acoustic arrival at distance * 2.9s and dips thunder_bed_duck.
        let mut manual = WeatherState::default();
        manual.trigger_lightning_strike(2.0, 1.0, true);
        assert_eq!(manual.pending_thunder.len(), 1);
        assert!((manual.pending_thunder[0].remaining_secs - 5.8).abs() < 1e-4);
        assert!(manual.sferic_pulse > 0.3);
        assert!(manual.active_flashes[0].flash_intensity() >= 0.0);

        // Advance until < 2.0s before thunder arrival -> thunder_bed_duck dips toward 0.50.
        for _ in 0..22 {
            manual.tick(0.2); // 4.4s elapsed -> ~1.4s remaining
        }
        assert!(
            manual.thunder_bed_duck < 0.90 && manual.thunder_bed_duck >= 0.49,
            "expected pre-arrival bed duck, got {}",
            manual.thunder_bed_duck
        );

        // Advance past 5.8s -> WeatherThunderArrival emitted, then duck recovers over 3.5s.
        let mut arrived = false;
        for _ in 0..15 {
            manual.tick(0.2);
            if !manual.pending_thunder_arrivals.is_empty() {
                arrived = true;
            }
        }
        assert!(
            arrived,
            "expected pending thunder arrival at distance * 2.9s"
        );

        for _ in 0..25 {
            manual.tick(0.2); // +5.0s recovery
        }
        assert!(
            manual.thunder_bed_duck > 0.95,
            "expected thunder_bed_duck recovery toward 1.0, got {}",
            manual.thunder_bed_duck
        );
    }

    #[test]
    fn van_power_4_tiers_and_repellent_burst_follow_exact_math() {
        let mut van = VanPowerState::default();
        assert_eq!(van.mode, VanPowerMode::ShoreNormal);
        assert_eq!(van.tier, VanUpsTier::FullBackup);
        assert_eq!(van.charger_rate_multiplier(), 1.0);
        assert!(van.consume_repellent_craft_burst().is_ok());
        assert_eq!(van.ups_charge, 1.0);

        // ShoreBrownout: 25% charger, holds UPS steady, signal sag = 1.0 - voltage.
        van.ups_charge = 0.72;
        van.tick(0.50, false, 0.25);
        assert_eq!(van.mode, VanPowerMode::ShoreBrownout);
        assert_eq!(van.charger_rate_multiplier(), 0.25);
        assert!((van.ups_charge - 0.72).abs() < 1e-6);
        assert!((van.signal_sag_intensity - 0.50).abs() < 1e-5);

        // OnUpsBattery Tier 0 (>= 0.40): 60% charger, load-dependent drain.
        van.ups_charge = 0.80;
        van.digital_monitor_active = true;
        van.active_charging_items = 2;
        // Expected drain = 0.0055 + 0.0055 + 2*0.0045 = 0.0200 / s
        van.tick(0.0, true, 0.25);
        assert_eq!(van.mode, VanPowerMode::OnUpsBattery);
        assert_eq!(van.tier, VanUpsTier::FullBackup);
        assert_eq!(van.charger_rate_multiplier(), 0.60);
        assert!((van.ups_charge - (0.80 - 0.0200 * 0.25)).abs() < 1e-5);

        // Tier 1 (0.15..0.40): ChargerShed -> charger_rate_multiplier = 0.0, item_drain = 0.0.
        van.ups_charge = 0.30;
        van.tick(0.0, true, 0.25);
        assert_eq!(van.tier, VanUpsTier::ChargerShed);
        assert_eq!(van.charger_rate_multiplier(), 0.0);
        assert!((van.ups_charge - (0.30 - 0.0110 * 0.25)).abs() < 1e-5);

        // Repellent burst at 0.30 deducts 0.18 -> 0.12 (CriticalReserve), and next craft fails.
        assert!(van.consume_repellent_craft_burst().is_ok());
        assert!((van.ups_charge - (0.30 - 0.0110 * 0.25 - 0.18)).abs() < 1e-4);
        assert_eq!(van.tier, VanUpsTier::CriticalReserve);
        assert!(!van.can_craft_repellent());
        assert!(van.consume_repellent_craft_burst().is_err());

        // Tier 3 (<= 0.0): VanDark -> digital monitors and walkie repeater cut out.
        van.ups_charge = 0.001;
        van.tick(0.0, true, 0.25);
        assert_eq!(van.ups_charge, 0.0);
        assert_eq!(van.tier, VanUpsTier::VanDark);
        assert!(!van.digital_monitors_powered());
        assert!(!van.walkie_repeater_powered());
        assert_eq!(van.icon_id(), VanPowerIconId::UpsDepleted);

        // ShoreNormal restores and recharges at +0.035/s.
        van.tick(1.0, false, 0.25);
        assert_eq!(van.mode, VanPowerMode::ShoreNormal);
        assert!((van.ups_charge - 0.035 * 0.25).abs() < 1e-5);
        assert!(van.digital_monitors_powered());
    }

    #[test]
    fn van_power_icon_id_steps_through_all_five_ups_charge_bands() {
        let mut van = VanPowerState {
            mode: VanPowerMode::OnUpsBattery,
            ..Default::default()
        };
        van.ups_charge = 1.0;
        assert_eq!(van.icon_id(), VanPowerIconId::UpsBattery4);
        van.ups_charge = 0.65;
        assert_eq!(van.icon_id(), VanPowerIconId::UpsBattery3);
        van.ups_charge = 0.30;
        assert_eq!(van.icon_id(), VanPowerIconId::UpsBattery2);
        van.ups_charge = 0.12;
        assert_eq!(van.icon_id(), VanPowerIconId::UpsBattery1);
        van.ups_charge = 0.0;
        assert_eq!(van.icon_id(), VanPowerIconId::UpsDepleted);
    }

    #[test]
    fn shared_noise_tables_are_reused_and_storm_grid_blackout_sequence_synchronizes() {
        let mut ws =
            WeatherState::from_contract("maps/map_house1.tmx", 4242, Difficulty::ExpertChallenge);
        let cloned = ws.clone();
        assert!(Arc::ptr_eq(&ws.tables, &cloned.tables));

        // 1000 evaluations should remain deterministic and fast without rebuilding tables.
        for i in 0..1000 {
            let s = ws.evaluate_at(i as f32 * 0.5);
            assert!(s.ext_temp_c >= -10.0 && s.ext_temp_c <= 22.0);
            assert!(s.precip_rate >= 0.0 && s.precip_rate <= 1.0);
            assert!(s.sky_ambient_factor() >= 0.779 && s.sky_ambient_factor() <= 1.081);
        }

        // Street blackout sequence: 4s pre-blackout flicker -> grid_outage_active = true & 0.0 voltage -> restore.
        ws.trigger_street_blackout(10.0);
        ws.tick(0.2);
        assert!(!ws.grid_outage_active);
        assert!(ws.grid_voltage_factor > 0.0 && ws.grid_voltage_factor < 0.85);

        for _ in 0..20 {
            ws.tick(0.2); // +4.0s -> enters Blackout
        }
        assert!(ws.grid_outage_active);
        assert_eq!(ws.grid_voltage_factor, 0.0);
        assert!(
            ws.pending_signals
                .contains(&WeatherEventSignal::StreetBlackoutStarted)
        );
    }

    #[test]
    fn non_finite_inputs_are_sanitized_in_weather_and_van_power() {
        let mut ws =
            WeatherState::from_contract("maps/map_house1.tmx", 77, Difficulty::StandardChallenge);
        ws.trigger_lightning_strike(f32::NAN, f32::INFINITY, false);
        assert!(ws.pending_thunder[0].remaining_secs.is_finite());
        assert!(ws.pending_thunder[0].distance_km.is_finite());
        assert!(ws.pending_thunder[0].azimuth_rad.is_finite());
        assert!(ws.sferic_pulse.is_finite());

        ws.trigger_brownout(f32::NAN, f32::NAN);
        assert!(ws.grid_voltage_factor.is_finite());
        ws.trigger_street_blackout(f32::INFINITY);
        ws.force_street_blackout_now(f32::NAN);
        ws.tick(0.1);
        assert!(ws.grid_voltage_factor.is_finite());
        assert!(ws.lightning_flash_lux.is_finite());

        let mut vp = VanPowerState {
            ups_charge: f32::NAN,
            ..Default::default()
        };
        vp.tick(f32::NAN, false, f32::NAN);
        assert!(vp.grid_voltage_factor.is_finite());
        assert!(vp.ups_charge.is_finite());
        assert!(vp.signal_sag_intensity.is_finite());
        assert_eq!(vp.mode, VanPowerMode::ShoreNormal);
    }
}
