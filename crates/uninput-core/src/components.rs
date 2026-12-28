use bevy::prelude::*;
use unsettings_core::controls::ControlKeys;

/// Component that acts as a virtual joystick for player movement.
/// All input systems write to this component, and the movement system reads from it.
#[derive(Component, Debug, Clone)]
pub struct PlayerInput {
    /// The desired movement direction and magnitude.
    /// This is a normalized Vec2 where:
    /// - x represents left/right movement (-1 is left, 1 is right)
    /// - y represents up/down movement (-1 is down, 1 is up)
    ///
    /// If no movement is desired, this will be Vec2::ZERO
    pub movement: Vec2,

    /// Whether the player wants to run.
    pub run: bool,

    /// Whether the player wants to interact with an object.
    pub interact: bool,

    /// Optional explicit entity to interact with (e.g., from a clicked `WaypointType::Interact`
    /// or targeted agent action). When `None`, bare `[E]` interaction selects the closest
    /// interactive entity within range.
    pub interact_target: Option<Entity>,

    /// Whether the player wants to grab an object.
    pub grab: bool,

    /// Whether the player wants to drop an object.
    pub drop: bool,

    /// Whether the player wants to hide.
    pub hide_requested: bool,

    /// Whether the player wants to stop hiding.
    pub unhide_requested: bool,

    /// Whether the player wants to use the item in their right hand.
    pub use_right_hand: bool,

    /// Whether the player wants to use the item in their left hand.
    pub use_left_hand: bool,

    /// Cycle inventory.
    pub inventory_cycle: bool,

    /// Cycle inventory in the reverse direction.
    pub inventory_cycle_prev: bool,

    /// Swap hands (retired).
    pub inventory_swap: bool,

    /// Tap intents for belt slots `[1]`–`[4]` (draw or toggle active item).
    pub belt_tap: [bool; 4],

    /// Held state for belt slots `[1]`–`[4]` (sustained hold drives channeled drop/deploy).
    pub belt_hold: [bool; 4],

    /// Toggle docked 2×4 Backpack overlay (`[Tab]`).
    pub toggle_backpack: bool,

    /// Snap-close Backpack overlay and cancel any active channel (`Esc`/`Shift`).
    pub cancel_backpack: bool,

    /// The desired aiming direction and magnitude.
    pub aim_direction: Vec2,
}

impl Default for PlayerInput {
    fn default() -> Self {
        Self {
            movement: Vec2::ZERO,
            run: false,
            interact: false,
            interact_target: None,
            grab: false,
            drop: false,
            hide_requested: false,
            unhide_requested: false,
            use_right_hand: false,
            use_left_hand: false,
            inventory_cycle: false,
            inventory_cycle_prev: false,
            inventory_swap: false,
            belt_tap: [false; 4],
            belt_hold: [false; 4],
            toggle_backpack: false,
            cancel_backpack: false,
            aim_direction: Vec2::ZERO,
        }
    }
}

impl PlayerInput {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear transient one-shot input events.
    pub fn clear(&mut self) {
        self.interact = false;
        self.interact_target = None;
        self.grab = false;
        self.drop = false;
        self.hide_requested = false;
        self.unhide_requested = false;
        self.use_right_hand = false;
        self.use_left_hand = false;
        self.inventory_cycle = false;
        self.inventory_cycle_prev = false;
        self.inventory_swap = false;
        self.belt_tap = [false; 4];
        self.toggle_backpack = false;
        self.cancel_backpack = false;
    }

    /// Completely zero all input state, including persistent fields like movement and run.
    /// Use this when input focus is lost (modal opens) to prevent stale drift/walking-in-place.
    /// Unlike `clear()`, this also resets `movement`, `run`, and `aim_direction`.
    pub fn zero(&mut self) {
        *self = Self::default();
    }
}

/// The keyboard control scheme for the player (WASD, IJKL, etc.).
#[derive(Component, Debug, Clone, Default)]
pub struct PlayerInputMapping {
    pub controls: ControlKeys,
}
