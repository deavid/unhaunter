use crate::http_bridge::AgentCommandQueues;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use unnoise_core::weather::{VanPowerState, WeatherArchetype, WeatherState};

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct DebugWeatherRequest {
    pub archetype: Option<String>,
    pub base_temp_c: Option<f32>,
    pub precip_bias: Option<f32>,
    pub wind_base_bias: Option<f32>,
    pub surface_wetness: Option<f32>,
    pub trigger_lightning_km: Option<f32>,
    pub lightning_azimuth_rad: Option<f32>,
    pub trigger_brownout_secs: Option<f32>,
    pub trigger_blackout_secs: Option<f32>,
    pub ups_charge: Option<f32>,
    pub restore_grid: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DebugWeatherResponse {
    pub ok: bool,
    pub condition_label: String,
    pub ext_temp_c: f32,
    pub precip_rate: f32,
    pub snow_fraction: f32,
    pub surface_wetness: f32,
    pub wind_base: f32,
    pub live_gust_surge: f32,
    pub lightning_flash_lux: f32,
    pub grid_voltage_factor: f32,
    pub grid_outage_active: bool,
    pub ups_charge: f32,
    pub van_power_mode: String,
    pub van_ups_tier: String,
}

fn parse_archetype(s: &str) -> Option<WeatherArchetype> {
    match s.to_ascii_lowercase().as_str() {
        "clear" | "clearmoonlit" => Some(WeatherArchetype::ClearMoonlit),
        "partlycloudy" | "partlycloudynight" => Some(WeatherArchetype::PartlyCloudyNight),
        "overcast" | "overcastbreeze" => Some(WeatherArchetype::OvercastBreeze),
        "drizzle" | "lightdrizzle" => Some(WeatherArchetype::LightDrizzle),
        "rain" | "steadyrain" => Some(WeatherArchetype::SteadyRain),
        "sleet" | "coldsleet" => Some(WeatherArchetype::ColdSleet),
        "snow" | "snowfall" => Some(WeatherArchetype::Snowfall),
        "storm" | "electricalstorm" => Some(WeatherArchetype::ElectricalStorm),
        "gale" | "wintergale" => Some(WeatherArchetype::WinterGale),
        _ => None,
    }
}

pub(crate) fn handle_debug_weather_requests(
    mut queues: ResMut<AgentCommandQueues>,
    mut weather: Option<ResMut<WeatherState>>,
    mut van_power: Option<ResMut<VanPowerState>>,
) {
    while let Some((req, reply)) = queues.debug_weather.pop_front() {
        let Some(ref mut w) = weather else {
            let _ = reply.send(DebugWeatherResponse {
                ok: false,
                condition_label: "Unavailable".to_string(),
                ext_temp_c: 0.0,
                precip_rate: 0.0,
                snow_fraction: 0.0,
                surface_wetness: 0.0,
                wind_base: 0.0,
                live_gust_surge: 0.0,
                lightning_flash_lux: 0.0,
                grid_voltage_factor: 1.0,
                grid_outage_active: false,
                ups_charge: 1.0,
                van_power_mode: "Unknown".to_string(),
                van_ups_tier: "Unknown".to_string(),
            });
            continue;
        };

        if let Some(ref arch_str) = req.archetype
            && let Some(arch) = parse_archetype(arch_str)
        {
            w.apply_profile_override(
                arch,
                req.base_temp_c,
                req.precip_bias,
                req.wind_base_bias,
                req.surface_wetness,
            );
        } else if req.base_temp_c.is_some()
            || req.precip_bias.is_some()
            || req.wind_base_bias.is_some()
            || req.surface_wetness.is_some()
        {
            let arch = w.archetype;
            w.apply_profile_override(
                arch,
                req.base_temp_c,
                req.precip_bias,
                req.wind_base_bias,
                req.surface_wetness,
            );
        }

        if let Some(dist_km) = req.trigger_lightning_km {
            let az = req.lightning_azimuth_rad.unwrap_or(0.65);
            w.trigger_lightning_strike(dist_km, az, false);
        }
        if req.restore_grid == Some(true) {
            w.restore_grid_now();
        }
        if let Some(secs) = req.trigger_brownout_secs {
            w.trigger_brownout(secs, 0.48);
        }
        if let Some(secs) = req.trigger_blackout_secs {
            w.force_street_blackout_now(secs);
        }
        if let (Some(ups), Some(vp)) = (req.ups_charge, van_power.as_mut())
            && ups.is_finite()
        {
            vp.ups_charge = ups.clamp(0.0, 1.0);
        }

        let (ups_charge, mode_str, tier_str) = van_power.as_deref().map_or_else(
            || (1.0, "ShoreNormal".to_string(), "FullBackup".to_string()),
            |vp| {
                (
                    vp.ups_charge,
                    format!("{:?}", vp.mode),
                    format!("{:?}", vp.tier),
                )
            },
        );

        let _ = reply.send(DebugWeatherResponse {
            ok: true,
            condition_label: w.condition_label().to_string(),
            ext_temp_c: w.ext_temp_c,
            precip_rate: w.precip_rate,
            snow_fraction: w.snow_fraction,
            surface_wetness: w.surface_wetness,
            wind_base: w.wind_base,
            live_gust_surge: w.live_gust_surge,
            lightning_flash_lux: w.lightning_flash_lux,
            grid_voltage_factor: w.grid_voltage_factor,
            grid_outage_active: w.grid_outage_active,
            ups_charge,
            van_power_mode: mode_str,
            van_ups_tier: tier_str,
        });
    }
}
