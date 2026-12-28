use bevy::prelude::*;

use crate::components::playergear::BELT_SLOT_COUNT;
use crate::messages::BackpackSwapTarget;

pub const DEPLOY_CHANNEL_SECS: f32 = 1.6;
pub const RUMMAGE_CHANNEL_SECS: f32 = 1.1;
pub const BELT_HOLD_THRESHOLD_SECS: f32 = 0.25;

pub const BELT_SELECT_POP_SECS: f32 = 0.16;
pub const BELT_POWER_PULSE_SECS: f32 = 0.16;
pub const BELT_EMPTY_SHAKE_SECS: f32 = 0.13;
pub const BELT_POWER_DIP_SECS: f32 = 0.045;
pub const BELT_BASE_ICON_SIZE_PX: f32 = 48.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BeltSlotAnimKind {
    SelectPop,
    PowerPulse { is_on: bool },
    EmptyShake,
}

#[derive(Debug, Clone, Copy)]
pub struct BeltSlotAnim {
    pub kind: BeltSlotAnimKind,
    pub elapsed: f32,
    pub duration: f32,
}

impl BeltSlotAnim {
    pub fn progress(&self) -> f32 {
        if self.duration <= 0.0 {
            1.0
        } else {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        }
    }
}

/// Client-local tactile UI micro-animation state for the `[1]`–`[4]` tool belt
/// and the under-character single-icon readout pill.
#[derive(Resource, Debug, Default, Clone)]
pub struct BeltUiFeedbackState {
    pub slot_anims: [Option<BeltSlotAnim>; BELT_SLOT_COUNT],
    pub pill_pulse: Option<BeltSlotAnim>,
}

impl BeltUiFeedbackState {
    pub fn trigger_select(&mut self, slot: usize) {
        let anim = BeltSlotAnim {
            kind: BeltSlotAnimKind::SelectPop,
            elapsed: 0.0,
            duration: BELT_SELECT_POP_SECS,
        };
        if let Some(slot_anim) = self.slot_anims.get_mut(slot) {
            *slot_anim = Some(anim);
        }
        self.pill_pulse = Some(anim);
    }

    pub fn trigger_power(&mut self, slot: usize, is_on: bool, update_pill: bool) {
        let anim = BeltSlotAnim {
            kind: BeltSlotAnimKind::PowerPulse { is_on },
            elapsed: 0.0,
            duration: BELT_POWER_PULSE_SECS,
        };
        if let Some(slot_anim) = self.slot_anims.get_mut(slot) {
            *slot_anim = Some(anim);
        }
        if update_pill {
            self.pill_pulse = Some(anim);
        }
    }

    pub fn trigger_pill_power(&mut self, is_on: bool) {
        self.pill_pulse = Some(BeltSlotAnim {
            kind: BeltSlotAnimKind::PowerPulse { is_on },
            elapsed: 0.0,
            duration: BELT_POWER_PULSE_SECS,
        });
    }

    pub fn trigger_empty(&mut self, slot: usize) {
        if let Some(slot_anim) = self.slot_anims.get_mut(slot) {
            *slot_anim = Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::EmptyShake,
                elapsed: 0.0,
                duration: BELT_EMPTY_SHAKE_SECS,
            });
        }
    }

    pub fn tick(&mut self, dt: f32) {
        let advance = |entry: &mut Option<BeltSlotAnim>| {
            if let Some(anim) = entry.as_mut() {
                anim.elapsed += dt;
                if anim.elapsed >= anim.duration {
                    *entry = None;
                }
            }
        };
        for slot_anim in &mut self.slot_anims {
            advance(slot_anim);
        }
        advance(&mut self.pill_pulse);
    }

    pub fn vertical_offset_px(selected: bool, anim: Option<BeltSlotAnim>) -> f32 {
        vertical_offset_px(selected, anim)
    }

    pub fn horizontal_offset_px(anim: Option<BeltSlotAnim>) -> f32 {
        horizontal_offset_px(anim)
    }

    pub fn icon_size_px(anim: Option<BeltSlotAnim>) -> f32 {
        icon_size_px(anim)
    }
}

/// Vertical `top` offset (in unscaled px) for a belt slot card.
pub fn vertical_offset_px(selected: bool, anim: Option<BeltSlotAnim>) -> f32 {
    let rest = if selected { -5.0 } else { 0.0 };
    match anim {
        Some(a) => match a.kind {
            BeltSlotAnimKind::SelectPop => {
                let t = a.progress();
                let ease = 1.0 - (1.0 - t) * (1.0 - t);
                -9.0 + (-5.0 - (-9.0)) * ease
            }
            BeltSlotAnimKind::PowerPulse { .. } => {
                let dip_end = BELT_POWER_DIP_SECS.min(a.duration);
                if a.elapsed <= dip_end && dip_end > 0.0 {
                    let p = (a.elapsed / dip_end).clamp(0.0, 1.0);
                    rest + 2.5 * p
                } else {
                    let rem_dur = (a.duration - dip_end).max(0.001);
                    let r = ((a.elapsed - dip_end) / rem_dur).clamp(0.0, 1.0);
                    let ease = 1.0 - (1.0 - r) * (1.0 - r);
                    rest + 2.5 * (1.0 - ease)
                }
            }
            BeltSlotAnimKind::EmptyShake => rest,
        },
        None => rest,
    }
}

/// Horizontal `left` offset (in unscaled px) for a belt slot card.
pub fn horizontal_offset_px(anim: Option<BeltSlotAnim>) -> f32 {
    match anim {
        Some(a) if a.kind == BeltSlotAnimKind::EmptyShake => {
            let t = a.progress();
            let decay = 1.0 - t;
            (t * std::f32::consts::TAU * 3.0).sin() * 3.0 * decay
        }
        _ => 0.0,
    }
}

/// Belt slot icon width/height (in unscaled px).
pub fn icon_size_px(anim: Option<BeltSlotAnim>) -> f32 {
    match anim {
        Some(a) if a.kind == BeltSlotAnimKind::SelectPop => {
            let t = a.progress();
            BELT_BASE_ICON_SIZE_PX + 5.0 * (t * std::f32::consts::PI).sin()
        }
        _ => BELT_BASE_ICON_SIZE_PX,
    }
}

/// Linearly interpolates between two colors in sRGB-alpha space.
pub fn lerp_srgba(base: Color, target: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let a = base.to_srgba();
    let b = target.to_srgba();
    Color::srgba(
        a.red + (b.red - a.red) * t,
        a.green + (b.green - a.green) * t,
        a.blue + (b.blue - a.blue) * t,
        a.alpha + (b.alpha - a.alpha) * t,
    )
}

/// Active channeled inventory operation (deploy/drop or backpack rummage swap).
#[derive(Debug, Clone)]
pub enum InventoryChannel {
    DeployBelt {
        slot: u8,
        elapsed: f32,
        duration: f32,
    },
    DeployOverflow {
        elapsed: f32,
        duration: f32,
    },
    RummageSwap {
        bag_slot: u8,
        target: BackpackSwapTarget,
        elapsed: f32,
        duration: f32,
    },
}

impl InventoryChannel {
    pub fn progress(&self) -> f32 {
        let (e, d) = match self {
            InventoryChannel::DeployBelt {
                elapsed, duration, ..
            }
            | InventoryChannel::DeployOverflow {
                elapsed, duration, ..
            }
            | InventoryChannel::RummageSwap {
                elapsed, duration, ..
            } => (*elapsed, *duration),
        };
        if d <= 0.0 {
            1.0
        } else {
            (e / d).clamp(0.0, 1.0)
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            InventoryChannel::DeployBelt { .. } | InventoryChannel::DeployOverflow { .. } => {
                "Deploying..."
            }
            InventoryChannel::RummageSwap { .. } => "Rummaging...",
        }
    }
}

/// Shared client-local UI state for the docked 2×4 Backpack overlay, click-to-swap
/// selection, aim-freeze hover guard, and active channeled deploy/rummage progress.
#[derive(Resource, Debug, Default, Clone)]
pub struct BackpackUiState {
    pub is_open: bool,
    pub cursor_over_ui: bool,
    pub cursor_over_hud: bool,
    pub mouse_belt_hold: [bool; 4],
    pub mouse_overflow_hold: bool,
    pub selected_bag_slot: Option<u8>,
    pub selected_belt_slot: Option<u8>,
    pub hovered_bag_slot: Option<u8>,
    pub active_channel: Option<InventoryChannel>,
    /// True during the single frame `Esc` snapped the backpack shut so pause doesn't open.
    pub escape_consumed_frame: bool,
}

impl BackpackUiState {
    pub fn channel_progress(&self) -> Option<f32> {
        self.active_channel.as_ref().map(InventoryChannel::progress)
    }

    pub fn cancel_channel(&mut self) -> bool {
        self.active_channel.take().is_some()
    }

    pub fn close_and_cancel(&mut self) -> bool {
        let was_open_or_active = self.is_open || self.active_channel.is_some();
        self.is_open = false;
        self.cursor_over_ui = false;
        self.cursor_over_hud = false;
        self.mouse_belt_hold = [false; 4];
        self.mouse_overflow_hold = false;
        self.selected_bag_slot = None;
        self.selected_belt_slot = None;
        self.hovered_bag_slot = None;
        self.active_channel = None;
        was_open_or_active
    }
}

/// Marker on the HUD container for tool belt slot `0..4`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BeltSlotUi(pub u8);

/// Marker on the `ImageNode` inside tool belt slot `0..4`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BeltSlotIcon(pub u8);

/// Marker on the channeled-deploy progress fill bar inside tool belt slot `0..4`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BeltSlotProgress(pub u8);

/// Marker on the compact "ON" indicator dot inside tool belt slot `0..4`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BeltSlotOnDot(pub u8);

/// Marker on the `[1]`–`[4]` keycap label inside tool belt slot `0..4`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BeltSlotKeycap(pub u8);

/// Marker on the distinct unclipped Overflow Hand HUD slot root (hidden when empty).
#[derive(Component, Debug, Clone, Copy)]
pub struct OverflowSlotRoot;

/// Marker on the `ImageNode` inside the Overflow Hand HUD slot.
#[derive(Component, Debug, Clone, Copy)]
pub struct OverflowSlotIcon;

/// Marker on the progress fill bar inside the Overflow Hand HUD slot.
#[derive(Component, Debug, Clone, Copy)]
pub struct OverflowSlotProgress;

/// Marker on the clickable `[Tab]` Backpack toggle button in the bottom HUD.
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackToggleButton;

/// Marker on the `N/8` backpack count text inside the bottom HUD button.
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackCountText;

/// Marker on the docked 2×4 Backpack overlay panel directly above the belt bar.
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackOverlayRoot;

/// Marker on a clickable/hoverable backpack grid slot (`0..8`).
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackSlotUi(pub u8);

/// Marker on the `ImageNode` inside backpack grid slot `0..8`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackSlotIcon(pub u8);

/// Marker on the rummage progress fill bar inside backpack grid slot `0..8`.
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackSlotProgress(pub u8);

/// Marker on the compact status/hint text inside the Backpack overlay header.
#[derive(Component, Debug, Clone, Copy)]
pub struct BackpackChannelStatusText;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rummage_channel_duration_and_progress() {
        assert!((RUMMAGE_CHANNEL_SECS - 1.1).abs() < f32::EPSILON);

        let half = InventoryChannel::RummageSwap {
            bag_slot: 0,
            target: BackpackSwapTarget::BeltSlot(0),
            elapsed: 0.55,
            duration: RUMMAGE_CHANNEL_SECS,
        };
        assert!((half.progress() - 0.5).abs() < f32::EPSILON);

        let full = InventoryChannel::RummageSwap {
            bag_slot: 0,
            target: BackpackSwapTarget::BeltSlot(0),
            elapsed: 1.1,
            duration: RUMMAGE_CHANNEL_SECS,
        };
        assert!((full.progress() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn belt_feedback_triggers_and_tick_expiry() {
        let mut fb = BeltUiFeedbackState::default();
        fb.trigger_select(1);
        assert!(matches!(
            fb.slot_anims[1],
            Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::SelectPop,
                elapsed,
                duration,
            }) if elapsed == 0.0 && (duration - BELT_SELECT_POP_SECS).abs() < f32::EPSILON
        ));
        assert!(matches!(
            fb.pill_pulse,
            Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::SelectPop,
                ..
            })
        ));

        // Background light auto-off updates slot 0 without touching pill_pulse.
        fb.trigger_power(0, false, false);
        assert!(matches!(
            fb.slot_anims[0],
            Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::PowerPulse { is_on: false },
                ..
            })
        ));
        assert!(matches!(
            fb.pill_pulse,
            Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::SelectPop,
                ..
            })
        ));

        // Active slot toggle updates both slot and pill_pulse.
        fb.trigger_power(2, true, true);
        assert!(matches!(
            fb.pill_pulse,
            Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::PowerPulse { is_on: true },
                ..
            })
        ));

        fb.trigger_empty(3);
        assert!(matches!(
            fb.slot_anims[3],
            Some(BeltSlotAnim {
                kind: BeltSlotAnimKind::EmptyShake,
                ..
            })
        ));

        // Tick 0.14s expires EmptyShake (0.13s) while keeping 0.16s animations alive.
        fb.tick(0.14);
        assert!(fb.slot_anims[3].is_none());
        assert!(fb.slot_anims[0].is_some());
        assert!(fb.slot_anims[1].is_some());
        assert!(fb.slot_anims[2].is_some());
        assert!(fb.pill_pulse.is_some());

        // Another 0.03s expires all remaining 0.16s animations.
        fb.tick(0.03);
        assert!(fb.slot_anims.iter().all(Option::is_none));
        assert!(fb.pill_pulse.is_none());
    }

    #[test]
    fn belt_feedback_math_helpers() {
        // At rest
        assert!((vertical_offset_px(true, None) - (-5.0)).abs() < f32::EPSILON);
        assert!((vertical_offset_px(false, None) - 0.0).abs() < f32::EPSILON);
        assert!((horizontal_offset_px(None) - 0.0).abs() < f32::EPSILON);
        assert!((icon_size_px(None) - 48.0).abs() < f32::EPSILON);

        // SelectPop: -9.0 -> -5.0 and icon 48 -> 53 -> 48
        let pop_start = BeltSlotAnim {
            kind: BeltSlotAnimKind::SelectPop,
            elapsed: 0.0,
            duration: BELT_SELECT_POP_SECS,
        };
        assert!((vertical_offset_px(true, Some(pop_start)) - (-9.0)).abs() < 1e-4);
        assert!((icon_size_px(Some(pop_start)) - 48.0).abs() < 1e-4);

        let pop_mid = BeltSlotAnim {
            elapsed: BELT_SELECT_POP_SECS * 0.5,
            ..pop_start
        };
        assert!((icon_size_px(Some(pop_mid)) - 53.0).abs() < 1e-3);
        let mid_y = vertical_offset_px(true, Some(pop_mid));
        assert!(mid_y > -9.0 && mid_y < -5.0);

        let pop_end = BeltSlotAnim {
            elapsed: BELT_SELECT_POP_SECS,
            ..pop_start
        };
        assert!((vertical_offset_px(true, Some(pop_end)) - (-5.0)).abs() < 1e-4);
        assert!((icon_size_px(Some(pop_end)) - 48.0).abs() < 1e-4);

        // PowerPulse: +2.5 downward dip at 45ms rebounding to rest
        let pulse_dip = BeltSlotAnim {
            kind: BeltSlotAnimKind::PowerPulse { is_on: true },
            elapsed: BELT_POWER_DIP_SECS,
            duration: BELT_POWER_PULSE_SECS,
        };
        assert!((vertical_offset_px(true, Some(pulse_dip)) - (-2.5)).abs() < 1e-4);
        assert!((vertical_offset_px(false, Some(pulse_dip)) - 2.5).abs() < 1e-4);

        let pulse_end = BeltSlotAnim {
            elapsed: BELT_POWER_PULSE_SECS,
            ..pulse_dip
        };
        assert!((vertical_offset_px(true, Some(pulse_end)) - (-5.0)).abs() < 1e-4);
        assert!((vertical_offset_px(false, Some(pulse_end)) - 0.0).abs() < 1e-4);

        // EmptyShake: damped ±3.0 oscillation decaying to 0
        let shake_quarter = BeltSlotAnim {
            kind: BeltSlotAnimKind::EmptyShake,
            elapsed: BELT_EMPTY_SHAKE_SECS / 12.0,
            duration: BELT_EMPTY_SHAKE_SECS,
        };
        let shake_x = horizontal_offset_px(Some(shake_quarter));
        assert!(shake_x > 2.0 && shake_x <= 3.0);

        let shake_end = BeltSlotAnim {
            elapsed: BELT_EMPTY_SHAKE_SECS,
            ..shake_quarter
        };
        assert!(horizontal_offset_px(Some(shake_end)).abs() < 1e-4);
    }
}
