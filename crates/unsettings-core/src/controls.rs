use bevy::prelude::*;
use serde::{Deserialize, Serialize};

fn default_belt_slots() -> [KeyCode; 4] {
    [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
    ]
}

fn default_backpack_toggle() -> KeyCode {
    KeyCode::Tab
}

/// Defines the keyboard controls for a player.
#[derive(Resource, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(default)]
pub struct ControlKeys {
    /// Key for moving up.
    pub up: KeyCode,
    /// Key for moving down.
    pub down: KeyCode,
    /// Key for moving left.
    pub left: KeyCode,
    /// Key for moving right.
    pub right: KeyCode,
    /// Key for interacting with objects (doors, switches, etc.).
    pub activate: KeyCode,
    /// Key for grabbing objects.
    pub grab: KeyCode,
    /// Key for dropping objects.
    pub drop: KeyCode,
    /// Retired legacy key for triggering the left-hand item.
    #[serde(alias = "torch")]
    pub left_hand_trigger: KeyCode,
    /// Key for triggering the active right-hand tool (e.g., EMF reader).
    #[serde(alias = "trigger")]
    pub right_hand_trigger: KeyCode,
    /// Key for cycling through belt items (`[Q]`).
    pub cycle: KeyCode,
    /// Retired legacy key for swapping left and right hand items.
    pub swap: KeyCode,
    /// Keys for quick-access belt slots `[1]`–`[4]` (tap to draw/toggle, hold to deploy/drop).
    #[serde(default = "default_belt_slots")]
    pub belt_slots: [KeyCode; 4],
    /// Key for toggling the docked 2×4 Backpack overlay.
    #[serde(default = "default_backpack_toggle")]
    pub backpack_toggle: KeyCode,
    /// Key for changing the evidence selection in the quick menu.
    pub change_evidence: KeyCode,
    /// Key for running (hold to move faster).
    pub run: KeyCode,
    /// Key for temporarily peeking at the opposite hand gear.
    pub left_hand_look: KeyCode,
    /// Retired legacy key for toggling looking on the left hand gear.
    pub left_hand_toggle: KeyCode,
    /// Key for moving the camera up.
    pub camera_up: KeyCode,
    /// Key for moving the camera down.
    pub camera_down: KeyCode,
    /// Key for moving the camera left.
    pub camera_left: KeyCode,
    /// Key for moving the camera right.
    pub camera_right: KeyCode,
}

impl Default for ControlKeys {
    fn default() -> Self {
        Self::WASD
    }
}

/// System for handling player movement, interaction, and collision.
///
/// This system processes player input, updates the player's position and
/// direction, handles interactions with interactive objects, and manages
/// collisions with the environment.
impl ControlKeys {
    pub const WASD: Self = ControlKeys {
        up: KeyCode::KeyW,
        down: KeyCode::KeyS,
        left: KeyCode::KeyA,
        right: KeyCode::KeyD,
        activate: KeyCode::KeyE,
        right_hand_trigger: KeyCode::KeyR,
        left_hand_trigger: KeyCode::NonConvert,
        cycle: KeyCode::KeyQ,
        swap: KeyCode::NonConvert,
        belt_slots: [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
        ],
        backpack_toggle: KeyCode::Tab,
        drop: KeyCode::KeyG,
        grab: KeyCode::KeyF,
        change_evidence: KeyCode::KeyC,
        run: KeyCode::ShiftLeft,
        left_hand_look: KeyCode::ControlLeft,
        left_hand_toggle: KeyCode::NonConvert,
        camera_up: KeyCode::ArrowUp,
        camera_down: KeyCode::ArrowDown,
        camera_left: KeyCode::ArrowLeft,
        camera_right: KeyCode::ArrowRight,
    };
    pub const ARROWS: Self = ControlKeys {
        up: KeyCode::ArrowUp,
        down: KeyCode::ArrowDown,
        left: KeyCode::ArrowLeft,
        right: KeyCode::ArrowRight,
        activate: KeyCode::KeyE,
        right_hand_trigger: KeyCode::KeyR,
        left_hand_trigger: KeyCode::NonConvert,
        cycle: KeyCode::KeyQ,
        swap: KeyCode::NonConvert,
        belt_slots: [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
        ],
        backpack_toggle: KeyCode::Tab,
        drop: KeyCode::KeyG,
        grab: KeyCode::KeyF,
        change_evidence: KeyCode::KeyC,
        run: KeyCode::ShiftLeft,
        left_hand_look: KeyCode::ControlLeft,
        left_hand_toggle: KeyCode::NonConvert,
        camera_up: KeyCode::ArrowUp,
        camera_down: KeyCode::ArrowDown,
        camera_left: KeyCode::ArrowLeft,
        camera_right: KeyCode::ArrowRight,
    };
    pub const IJKL: Self = ControlKeys {
        up: KeyCode::KeyI,
        down: KeyCode::KeyK,
        left: KeyCode::KeyJ,
        right: KeyCode::KeyL,
        activate: KeyCode::KeyO,
        left_hand_trigger: KeyCode::NonConvert,
        cycle: KeyCode::NonConvert,
        swap: KeyCode::NonConvert,
        belt_slots: [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
        ],
        backpack_toggle: KeyCode::Tab,
        grab: KeyCode::NonConvert,
        drop: KeyCode::NonConvert,
        right_hand_trigger: KeyCode::NonConvert,
        change_evidence: KeyCode::NonConvert,
        run: KeyCode::ShiftRight,
        left_hand_look: KeyCode::ShiftRight,
        left_hand_toggle: KeyCode::NonConvert,
        camera_up: KeyCode::ArrowUp,
        camera_down: KeyCode::ArrowDown,
        camera_left: KeyCode::ArrowLeft,
        camera_right: KeyCode::ArrowRight,
    };
    pub const NONE: Self = ControlKeys {
        up: KeyCode::NonConvert,
        down: KeyCode::NonConvert,
        left: KeyCode::NonConvert,
        right: KeyCode::NonConvert,
        activate: KeyCode::NonConvert,
        left_hand_trigger: KeyCode::NonConvert,
        cycle: KeyCode::NonConvert,
        swap: KeyCode::NonConvert,
        belt_slots: [
            KeyCode::NonConvert,
            KeyCode::NonConvert,
            KeyCode::NonConvert,
            KeyCode::NonConvert,
        ],
        backpack_toggle: KeyCode::NonConvert,
        grab: KeyCode::NonConvert,
        drop: KeyCode::NonConvert,
        right_hand_trigger: KeyCode::NonConvert,
        change_evidence: KeyCode::NonConvert,
        run: KeyCode::NonConvert,
        left_hand_look: KeyCode::NonConvert,
        left_hand_toggle: KeyCode::NonConvert,
        camera_up: KeyCode::NonConvert,
        camera_down: KeyCode::NonConvert,
        camera_left: KeyCode::NonConvert,
        camera_right: KeyCode::NonConvert,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v0_3_1_control_keys_ron_upgrades_cleanly_with_aliases_and_defaults() {
        let v031_ron = r#"ControlKeys(
    up: KeyI,
    down: KeyK,
    left: KeyJ,
    right: KeyL,
    activate: KeyO,
    grab: KeyF,
    drop: KeyG,
    torch: KeyX,
    trigger: KeyZ,
    cycle: KeyQ,
    swap: KeyT,
    change_evidence: KeyC,
    run: ShiftLeft,
    left_hand_look: ControlLeft,
    left_hand_toggle: CapsLock,
    camera_up: ArrowUp,
    camera_down: ArrowDown,
    camera_left: ArrowLeft,
    camera_right: ArrowRight,
)"#;

        let parsed: ControlKeys =
            ron::from_str(v031_ron).expect("v0.3.1 ControlKeys RON must deserialize");

        assert_eq!(parsed.up, KeyCode::KeyI);
        assert_eq!(parsed.activate, KeyCode::KeyO);
        assert_eq!(parsed.left_hand_trigger, KeyCode::KeyX);
        assert_eq!(parsed.right_hand_trigger, KeyCode::KeyZ);
        assert_eq!(parsed.belt_slots, default_belt_slots());
        assert_eq!(parsed.backpack_toggle, default_backpack_toggle());
    }

    #[test]
    fn partial_control_keys_ron_fills_missing_fields_from_default() {
        let partial_ron = r#"ControlKeys(
    up: ArrowUp,
    down: ArrowDown,
)"#;

        let parsed: ControlKeys =
            ron::from_str(partial_ron).expect("partial ControlKeys RON must deserialize");

        assert_eq!(parsed.up, KeyCode::ArrowUp);
        assert_eq!(parsed.down, KeyCode::ArrowDown);
        assert_eq!(parsed.left, ControlKeys::default().left);
        assert_eq!(
            parsed.right_hand_trigger,
            ControlKeys::default().right_hand_trigger
        );
        assert_eq!(parsed.belt_slots, default_belt_slots());
        assert_eq!(parsed.backpack_toggle, default_backpack_toggle());
    }
}
