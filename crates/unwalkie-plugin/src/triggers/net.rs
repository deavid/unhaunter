use bevy::prelude::*;
use unwalkie_core::events::walkie_types::{WalkieEvent, WalkieScope};
use unwalkie_core::messages::ProposeWalkieEvent;
use unwalkie_core::resources::WalkiePlay;

/// Presentation-layer walkie set.
///
/// - `WalkieScope::Local` events are evaluated and played directly on the local client
///   so personal coaching cues never hijack teammates' voice channels or profile stats.
/// - `WalkieScope::Squad` events run local cooldown checks and send a `ProposeWalkieEvent`
///   to the server authority, which gates and broadcasts via `BroadcastWalkieEvent`.
///
/// Returns `true` if accepted locally (for `Local`) or proposed to server (for `Squad`).
pub(crate) fn walkie_set_or_propose(
    event: WalkieEvent,
    time: f64,
    walkie_play: &mut WalkiePlay,
    ev_propose: &mut MessageWriter<ProposeWalkieEvent>,
) -> bool {
    match event.scope() {
        WalkieScope::Local => walkie_play.set(event, time),
        WalkieScope::Squad => {
            if walkie_play.set_client_propose(event.clone(), time) {
                ev_propose.write(ProposeWalkieEvent { event });
                true
            } else {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_events_play_locally_without_proposing_and_squad_events_propose() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<ProposeWalkieEvent>();
        app.init_resource::<WalkiePlay>();

        app.add_systems(
            Update,
            |mut wp: ResMut<WalkiePlay>, mut w: MessageWriter<ProposeWalkieEvent>| {
                // Local event queues directly on WalkiePlay and writes 0 ProposeWalkieEvent messages.
                assert!(walkie_set_or_propose(
                    WalkieEvent::GearInVan,
                    100.0,
                    &mut wp,
                    &mut w
                ));
            },
        );
        app.update();
        let sent_local = !app
            .world()
            .resource::<Messages<ProposeWalkieEvent>>()
            .is_empty();
        assert!(!sent_local, "Local event must not send ProposeWalkieEvent");
        assert_eq!(
            app.world().resource::<WalkiePlay>().event,
            Some(WalkieEvent::GearInVan)
        );

        // Squad event sends ProposeWalkieEvent instead of playing directly.
        let mut squad_app = App::new();
        squad_app.add_plugins(MinimalPlugins);
        squad_app.add_message::<ProposeWalkieEvent>();
        squad_app.init_resource::<WalkiePlay>();
        squad_app.add_systems(
            Update,
            |mut wp: ResMut<WalkiePlay>, mut w: MessageWriter<ProposeWalkieEvent>| {
                assert!(walkie_set_or_propose(
                    WalkieEvent::JournalConflictingEvidence,
                    100.0,
                    &mut wp,
                    &mut w,
                ));
            },
        );
        squad_app.update();
        let sent_squad = !squad_app
            .world()
            .resource::<Messages<ProposeWalkieEvent>>()
            .is_empty();
        assert!(sent_squad, "Squad event must send ProposeWalkieEvent");
        assert_eq!(squad_app.world().resource::<WalkiePlay>().event, None);
    }
}
