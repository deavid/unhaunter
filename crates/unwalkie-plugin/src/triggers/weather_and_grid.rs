//! Spec 21 v3 Lane 4.3: Emma weather & shore-grid walkie callout triggers.
//!
//! Maps `unnoise_core::weather::WeatherEventSignal` transitions to the 5 squad-scoped
//! `WalkieEvent` variants, honoring tutorial suppression rules:
//! - `TutorialChapter1 | TutorialChapter2`: suppress ALL weather & grid callouts.
//! - `TutorialChapter3`: suppress grid / blackout / UPS callouts (storm warning allowed).
//! - When `VanPowerState::walkie_repeater_powered()` is `false` (`VanDark`), suppress
//!   non-critical transmissions (repeater unpowered).

use bevy::prelude::*;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use unnoise_core::weather::{VanPowerState, WeatherEventSignal};
use unplayer_core::components::{MainPlayer, PlayerSpectating};
use unwalkie_core::events::walkie_types::WalkieEvent;
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

use crate::triggers::net::walkie_set_or_propose;

/// Pure mapping from `WeatherEventSignal` to `WalkieEvent` with tutorial gating.
pub(crate) fn map_weather_signal_to_walkie_event(
    signal: WeatherEventSignal,
    difficulty: Difficulty,
) -> Option<WalkieEvent> {
    if matches!(
        difficulty,
        Difficulty::TutorialChapter1 | Difficulty::TutorialChapter2
    ) {
        return None;
    }

    match signal {
        WeatherEventSignal::StormApproaching => Some(WalkieEvent::WeatherStormApproaching),
        WeatherEventSignal::GridBrownoutStarted => {
            (!matches!(difficulty, Difficulty::TutorialChapter3))
                .then_some(WalkieEvent::WeatherGridBrownout)
        }
        WeatherEventSignal::StreetBlackoutStarted => {
            (!matches!(difficulty, Difficulty::TutorialChapter3))
                .then_some(WalkieEvent::WeatherStreetBlackout)
        }
        WeatherEventSignal::VanUpsCritical => (!matches!(difficulty, Difficulty::TutorialChapter3))
            .then_some(WalkieEvent::WeatherVanUpsCritical),
        WeatherEventSignal::GridRestored => (!matches!(difficulty, Difficulty::TutorialChapter3))
            .then_some(WalkieEvent::WeatherGridRestored),
        WeatherEventSignal::RepellentUpsLockedOut => None,
    }
}

fn on_weather_event_signal(
    mut reader: MessageReader<WeatherEventSignal>,
    difficulty: Option<Res<CurrentDifficulty>>,
    van_power: Option<Res<VanPowerState>>,
    q_living_player: Query<(), (With<MainPlayer>, Without<PlayerSpectating>)>,
    mut walkie_play: ResMut<WalkiePlay>,
    mut ev_propose: MessageWriter<ProposeWalkieEvent>,
    time: Res<Time>,
) {
    let diff = difficulty.map_or(Difficulty::StandardChallenge, |d| d.0);
    let repeater_powered = van_power
        .as_deref()
        .is_none_or(VanPowerState::walkie_repeater_powered);
    let has_living_player = !q_living_player.is_empty();
    let now = time.elapsed_secs_f64();

    for &signal in reader.read() {
        // Always let GridRestored through so it cannot race with VanDark replication clearing.
        if (!repeater_powered && signal != WeatherEventSignal::GridRestored) || !has_living_player {
            continue;
        }
        if let Some(ev) = map_weather_signal_to_walkie_event(signal, diff) {
            walkie_set_or_propose(ev, now, &mut walkie_play, &mut ev_propose);
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        on_weather_event_signal.run_if(in_state(UIContextState::InGame)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tutorial_suppression_rules_gate_weather_and_grid_callouts() {
        let all_signals = [
            WeatherEventSignal::StormApproaching,
            WeatherEventSignal::GridBrownoutStarted,
            WeatherEventSignal::StreetBlackoutStarted,
            WeatherEventSignal::VanUpsCritical,
            WeatherEventSignal::GridRestored,
            WeatherEventSignal::RepellentUpsLockedOut,
        ];

        for diff in [Difficulty::TutorialChapter1, Difficulty::TutorialChapter2] {
            for sig in all_signals {
                assert_eq!(
                    map_weather_signal_to_walkie_event(sig, diff),
                    None,
                    "{sig:?} must be suppressed in {diff:?}"
                );
            }
        }

        // Chapter 3 suppresses grid/UPS callouts while allowing storm approach.
        assert_eq!(
            map_weather_signal_to_walkie_event(
                WeatherEventSignal::StormApproaching,
                Difficulty::TutorialChapter3
            ),
            Some(WalkieEvent::WeatherStormApproaching)
        );
        for grid_sig in [
            WeatherEventSignal::GridBrownoutStarted,
            WeatherEventSignal::StreetBlackoutStarted,
            WeatherEventSignal::VanUpsCritical,
            WeatherEventSignal::GridRestored,
        ] {
            assert_eq!(
                map_weather_signal_to_walkie_event(grid_sig, Difficulty::TutorialChapter3),
                None,
                "{grid_sig:?} must be suppressed in TutorialChapter3"
            );
        }

        // Standard challenge maps all 5 signals.
        assert_eq!(
            map_weather_signal_to_walkie_event(
                WeatherEventSignal::GridBrownoutStarted,
                Difficulty::StandardChallenge
            ),
            Some(WalkieEvent::WeatherGridBrownout)
        );
        assert_eq!(
            map_weather_signal_to_walkie_event(
                WeatherEventSignal::StreetBlackoutStarted,
                Difficulty::StandardChallenge
            ),
            Some(WalkieEvent::WeatherStreetBlackout)
        );
        assert_eq!(
            map_weather_signal_to_walkie_event(
                WeatherEventSignal::VanUpsCritical,
                Difficulty::StandardChallenge
            ),
            Some(WalkieEvent::WeatherVanUpsCritical)
        );
        assert_eq!(
            map_weather_signal_to_walkie_event(
                WeatherEventSignal::GridRestored,
                Difficulty::StandardChallenge
            ),
            Some(WalkieEvent::WeatherGridRestored)
        );
    }
}
