use uninput_core::components::PlayerInput;

/// Minimum interval between normal autopilot discrete actions (`<= 2.94 Hz`, strictly `<= 3 Hz`).
pub(crate) const HUMAN_INTERACTION_COOLDOWN_SECS: f32 = 0.34;

/// Brief reflex floor for emergency survival actions (hunt light-dousing, hiding, defensive Sage).
pub(crate) const EMERGENCY_SURVIVAL_COOLDOWN_SECS: f32 = 0.08;

/// Discrete action classes governed by the human-pace rate limiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionCategory {
    UiClick,
    WorldInteract,
    GearAction,
}

/// Urgency level separating normal investigation pacing from emergency survival reflexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionUrgency {
    Normal,
    Emergency,
}

/// Rate limiter enforcing human-paced (`<= 3 Hz`) discrete autopilot interactions
/// while leaving continuous steering, running, and aiming at full 60 Hz.
#[derive(Debug, Default, Clone)]
pub(crate) struct HumanPaceLimiter {
    global_cooldown_secs: f32,
    ui_cooldown_secs: f32,
    world_cooldown_secs: f32,
    gear_cooldown_secs: f32,
    emergency_cooldown_secs: f32,
}

impl HumanPaceLimiter {
    /// Zero all cooldown timers (e.g., when starting a new goal).
    pub(crate) fn reset(&mut self) {
        self.global_cooldown_secs = 0.0;
        self.ui_cooldown_secs = 0.0;
        self.world_cooldown_secs = 0.0;
        self.gear_cooldown_secs = 0.0;
        self.emergency_cooldown_secs = 0.0;
    }

    /// Advance all cooldown timers by `dt` seconds, clamped at zero.
    pub(crate) fn tick(&mut self, dt: f32) {
        let dt = dt.max(0.0);
        self.global_cooldown_secs = (self.global_cooldown_secs - dt).max(0.0);
        self.ui_cooldown_secs = (self.ui_cooldown_secs - dt).max(0.0);
        self.world_cooldown_secs = (self.world_cooldown_secs - dt).max(0.0);
        self.gear_cooldown_secs = (self.gear_cooldown_secs - dt).max(0.0);
        self.emergency_cooldown_secs = (self.emergency_cooldown_secs - dt).max(0.0);
    }

    /// Return `true` when an action of `category` and `urgency` is permitted this frame.
    pub(crate) fn can_act(&self, category: ActionCategory, urgency: ActionUrgency) -> bool {
        match urgency {
            ActionUrgency::Emergency => self.emergency_cooldown_secs <= 0.0,
            ActionUrgency::Normal => {
                let category_cd = match category {
                    ActionCategory::UiClick => self.ui_cooldown_secs,
                    ActionCategory::WorldInteract => self.world_cooldown_secs,
                    ActionCategory::GearAction => self.gear_cooldown_secs,
                };
                self.global_cooldown_secs <= 0.0 && category_cd <= 0.0
            }
        }
    }

    /// Record that an action of `category` and `urgency` was emitted this frame.
    pub(crate) fn record_action(&mut self, category: ActionCategory, urgency: ActionUrgency) {
        match urgency {
            ActionUrgency::Emergency => {
                self.emergency_cooldown_secs = EMERGENCY_SURVIVAL_COOLDOWN_SECS;
                self.global_cooldown_secs = self
                    .global_cooldown_secs
                    .max(EMERGENCY_SURVIVAL_COOLDOWN_SECS);
            }
            ActionUrgency::Normal => {
                self.global_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                match category {
                    ActionCategory::UiClick => {
                        self.ui_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                    }
                    ActionCategory::WorldInteract => {
                        self.world_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                    }
                    ActionCategory::GearAction => {
                        self.gear_cooldown_secs = HUMAN_INTERACTION_COOLDOWN_SECS;
                    }
                }
            }
        }
    }

    /// Consume a pacing slot if allowed, returning `true` when the action may proceed.
    pub(crate) fn try_consume(&mut self, category: ActionCategory, urgency: ActionUrgency) -> bool {
        if self.can_act(category, urgency) {
            self.record_action(category, urgency);
            true
        } else {
            false
        }
    }

    /// Gate discrete world-interaction and gear flags on `PlayerInput` while never altering
    /// continuous `movement`, `aim_direction`, `run`, or emergency `hide_requested`/`unhide_requested`.
    pub(crate) fn enforce_discrete_inputs(
        &mut self,
        input: &mut PlayerInput,
        urgency: ActionUrgency,
    ) -> usize {
        let mut allowed = 0;

        if input.interact {
            if self.try_consume(ActionCategory::WorldInteract, urgency) {
                allowed += 1;
            } else {
                input.interact = false;
            }
        }

        let has_gear_action = input.grab
            || input.drop
            || input.use_right_hand
            || input.use_left_hand
            || input.toggle_backpack
            || input.inventory_cycle
            || input.inventory_cycle_prev
            || input.inventory_swap
            || input.belt_tap.iter().any(|&b| b);

        if has_gear_action {
            if self.try_consume(ActionCategory::GearAction, urgency) {
                allowed += 1;
            } else {
                input.grab = false;
                input.drop = false;
                input.use_right_hand = false;
                input.use_left_hand = false;
                input.toggle_backpack = false;
                input.inventory_cycle = false;
                input.inventory_cycle_prev = false;
                input.inventory_swap = false;
                input.belt_tap = [false; 4];
            }
        }

        allowed
    }

    /// Gate newly-enqueued UI button presses appended after `pre_len`.
    pub(crate) fn enforce_ui_presses<T>(
        &mut self,
        presses: &mut Vec<T>,
        pre_len: usize,
        urgency: ActionUrgency,
    ) -> usize {
        if presses.len() <= pre_len {
            return 0;
        }
        if self.try_consume(ActionCategory::UiClick, urgency) {
            presses.truncate(pre_len + 1);
            1
        } else {
            presses.truncate(pre_len);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::Vec2;

    #[test]
    fn normal_ui_clicks_throttled_to_at_most_3_hz_over_one_second() {
        let mut limiter = HumanPaceLimiter::default();
        let dt = 1.0 / 60.0;
        let mut click_times = Vec::new();
        let mut presses: Vec<u32> = Vec::new();

        for frame in 0..60 {
            limiter.tick(dt);
            let pre_len = presses.len();
            presses.push(frame);
            let allowed = limiter.enforce_ui_presses(&mut presses, pre_len, ActionUrgency::Normal);
            if allowed > 0 {
                click_times.push(frame as f32 * dt);
            }
        }

        assert!(click_times.len() <= 3, "clicks={:?}", click_times);
        assert_eq!(click_times.len(), 3);
        assert_eq!(presses.len(), 3);
        for pair in click_times.windows(2) {
            assert!(
                pair[1] - pair[0] >= HUMAN_INTERACTION_COOLDOWN_SECS,
                "click interval {:.4}s < {:.4}s",
                pair[1] - pair[0],
                HUMAN_INTERACTION_COOLDOWN_SECS
            );
        }
    }

    #[test]
    fn normal_world_and_gear_interactions_throttled_while_movement_and_aim_stay_60hz() {
        let mut limiter = HumanPaceLimiter::default();
        let dt = 1.0 / 60.0;
        let expected_movement = Vec2::new(0.8, 0.6);
        let expected_aim = Vec2::new(240.0, 0.0);
        let mut total_discrete_allowed = 0usize;

        for _frame in 0..60 {
            limiter.tick(dt);
            let mut input = PlayerInput {
                movement: expected_movement,
                aim_direction: expected_aim,
                run: true,
                interact: true,
                grab: true,
                drop: true,
                use_right_hand: true,
                toggle_backpack: true,
                belt_tap: [true, false, false, false],
                ..Default::default()
            };

            let allowed = limiter.enforce_discrete_inputs(&mut input, ActionUrgency::Normal);
            total_discrete_allowed += allowed;

            // Continuous steering, run, and aim must remain 100% untouched every single frame.
            assert_eq!(input.movement, expected_movement);
            assert_eq!(input.aim_direction, expected_aim);
            assert!(input.run);

            if allowed == 0 {
                assert!(!input.interact);
                assert!(!input.grab);
                assert!(!input.drop);
                assert!(!input.use_right_hand);
                assert!(!input.toggle_backpack);
                assert_eq!(input.belt_tap, [false; 4]);
            }
        }

        assert!(
            total_discrete_allowed <= 3,
            "total_discrete_allowed={}",
            total_discrete_allowed
        );
    }

    #[test]
    fn emergency_survival_actions_bypass_normal_3hz_cooldown() {
        let mut limiter = HumanPaceLimiter::default();

        // t = 0.0s: Normal gear toggle consumes the 0.34s normal cooldown.
        let mut normal_input = PlayerInput {
            use_right_hand: true,
            ..Default::default()
        };
        assert_eq!(
            limiter.enforce_discrete_inputs(&mut normal_input, ActionUrgency::Normal),
            1
        );
        assert!(!limiter.can_act(ActionCategory::GearAction, ActionUrgency::Normal));

        // t = 0.016s: Hunt starts! Emergency light-douse sets both hands on one survival frame.
        limiter.tick(0.016);
        let mut douse_input = PlayerInput {
            use_right_hand: true,
            use_left_hand: true,
            ..Default::default()
        };
        assert_eq!(
            limiter.enforce_discrete_inputs(&mut douse_input, ActionUrgency::Emergency),
            1
        );
        assert!(douse_input.use_right_hand);
        assert!(douse_input.use_left_hand);

        // Next frame (t = 0.032s): still inside the 0.08s emergency reflex floor.
        limiter.tick(0.016);
        let mut blocked_emergency = PlayerInput {
            use_right_hand: true,
            ..Default::default()
        };
        assert_eq!(
            limiter.enforce_discrete_inputs(&mut blocked_emergency, ActionUrgency::Emergency),
            0
        );
        assert!(!blocked_emergency.use_right_hand);

        // After >= 0.08s total since emergency douse: follow-up emergency action is permitted.
        limiter.tick(0.07);
        let mut followup_emergency = PlayerInput {
            use_left_hand: true,
            ..Default::default()
        };
        assert_eq!(
            limiter.enforce_discrete_inputs(&mut followup_emergency, ActionUrgency::Emergency),
            1
        );
        assert!(followup_emergency.use_left_hand);
    }
}
