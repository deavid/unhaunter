use bevy::prelude::*;

/// Component for door lock visual indicator
#[derive(Component, Debug)]
pub(crate) struct LockIndicator {
    pub pulse_timer: Timer,
    pub base_alpha: f32,
    pub last_untinted_corners: Option<[LinearRgba; 4]>,
    pub last_tinted_corners: Option<[LinearRgba; 4]>,
}

impl Default for LockIndicator {
    fn default() -> Self {
        Self::new()
    }
}

impl LockIndicator {
    pub(crate) fn new() -> Self {
        Self {
            pulse_timer: Timer::from_seconds(1.0, TimerMode::Repeating),
            base_alpha: 0.8,
            last_untinted_corners: None,
            last_tinted_corners: None,
        }
    }
}
