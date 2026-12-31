use bevy::prelude::*;

/// Client-side decaying ion wake tracker state (Spec 12 §3.3).
#[derive(Component, Debug, Clone, Default, PartialEq)]
pub struct IonMeter {
    /// Smoothed ion trail reading in `eV` (`0.0..=120.0`).
    pub ev_reading: f32,
    /// Countdown timer for soft Geiger-like ion clicks.
    pub click_timer: f32,
}
