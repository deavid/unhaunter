use bevy::prelude::*;

/// Client-side smoothed electrostatic barometer state (Spec 12 §3.2).
#[derive(Component, Debug, Clone, PartialEq)]
pub struct EStaticMeter {
    /// Smoothed electrostatic field strength in `V/m`.
    pub field_v_per_m: f32,
    /// Countdown timer for sparse static discharge clicks at danger levels.
    pub click_timer: f32,
}

impl Default for EStaticMeter {
    fn default() -> Self {
        Self {
            field_v_per_m: 180.0,
            click_timer: 0.0,
        }
    }
}
