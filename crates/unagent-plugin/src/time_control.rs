use crate::autopilot::AutopilotState;
use crate::http_bridge::AgentCommandQueues;
use bevy::prelude::*;
use tokio::sync::oneshot;
use unagent_core::{TimeControlRequest, TimeControlResponse};
use uncommon_states_core::UIContextState;
use uninput_core::states::InGameUiState;
use unmission_core::types::SimulationState;
use unwalkie_core::resources::WalkiePlay;

pub(crate) const MAX_ADVANCE_SECS: f32 = 86_400.0;
pub(crate) const MAX_RELATIVE_SPEED: f32 = 1_000.0;

#[inline]
pub(crate) fn clamp_advance_secs(seconds: f32) -> f32 {
    seconds.clamp(0.0, MAX_ADVANCE_SECS)
}

pub(crate) fn validate_time_control_request(req: &TimeControlRequest) -> Result<(), String> {
    match req {
        TimeControlRequest::Pause | TimeControlRequest::Resume => Ok(()),
        TimeControlRequest::SetSpeed { speed } => {
            if !speed.is_finite() || *speed < 0.0 {
                Err(format!(
                    "invalid speed {speed}: must be finite and non-negative"
                ))
            } else {
                Ok(())
            }
        }
        TimeControlRequest::Advance { seconds, .. } => {
            if !seconds.is_finite() || *seconds < 0.0 {
                Err(format!(
                    "invalid seconds {seconds}: must be finite and non-negative"
                ))
            } else {
                Ok(())
            }
        }
    }
}

pub(crate) struct PendingAdvance {
    pub(crate) target_elapsed: f64,
    pub(crate) wake_on: Vec<String>,
    pub(crate) reply: oneshot::Sender<TimeControlResponse>,
}

#[derive(Resource, Default)]
pub(crate) struct AgentTimeState {
    pub(crate) pending_advance: Option<PendingAdvance>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_time_control(
    mut queues: ResMut<AgentCommandQueues>,
    mut time: ResMut<Time<Virtual>>,
    mut state: ResMut<AgentTimeState>,
    ui_context: Res<State<UIContextState>>,
    sim_state: Res<State<SimulationState>>,
    in_game_ui: Option<Res<State<InGameUiState>>>,
    walkie_play: Option<Res<WalkiePlay>>,
    autopilot: Option<Res<AutopilotState>>,
) {
    while let Some((req, reply)) = queues.time_controls.pop_front() {
        if let Err(err) = validate_time_control_request(&req) {
            let _ = reply.send(TimeControlResponse {
                ok: false,
                paused: time.is_paused(),
                elapsed_secs: time.elapsed_secs_f64(),
                woke_reason: format!("invalid_request: {err}"),
            });
            continue;
        }
        match req {
            TimeControlRequest::Pause => {
                time.pause();
                let _ = reply.send(TimeControlResponse {
                    ok: true,
                    paused: time.is_paused(),
                    elapsed_secs: time.elapsed_secs_f64(),
                    woke_reason: "paused".to_string(),
                });
            }
            TimeControlRequest::Resume => {
                time.unpause();
                let _ = reply.send(TimeControlResponse {
                    ok: true,
                    paused: time.is_paused(),
                    elapsed_secs: time.elapsed_secs_f64(),
                    woke_reason: "resumed".to_string(),
                });
            }
            TimeControlRequest::SetSpeed { speed } => {
                let clamped = speed.clamp(0.0, MAX_RELATIVE_SPEED);
                time.set_relative_speed(clamped);
                let _ = reply.send(TimeControlResponse {
                    ok: true,
                    paused: time.is_paused(),
                    elapsed_secs: time.elapsed_secs_f64(),
                    woke_reason: format!("speed_set_{}", clamped),
                });
            }
            TimeControlRequest::Advance { seconds, wake_on } => {
                if let Some(prev) = state.pending_advance.take() {
                    let _ = prev.reply.send(TimeControlResponse {
                        ok: false,
                        paused: time.is_paused(),
                        elapsed_secs: time.elapsed_secs_f64(),
                        woke_reason: "superseded".to_string(),
                    });
                }

                time.unpause();
                let target_elapsed = time.elapsed_secs_f64() + clamp_advance_secs(seconds) as f64;
                state.pending_advance = Some(PendingAdvance {
                    target_elapsed,
                    wake_on: wake_on.unwrap_or_default(),
                    reply,
                });
            }
        }
    }

    if let Some(pending) = state.pending_advance.take() {
        let mut woke_reason: Option<String> = None;

        for cond in &pending.wake_on {
            let triggered = match cond.as_str() {
                "in_game" => **ui_context == UIContextState::InGame,
                "ready" => **sim_state == SimulationState::Ready,
                "walkie" => walkie_play
                    .as_ref()
                    .is_some_and(|w| w.current_voice_line.is_some()),
                "truck" => in_game_ui
                    .as_ref()
                    .is_some_and(|s| ***s == InGameUiState::Truck),
                "autopilot_done" => autopilot.as_ref().is_some_and(|ap| ap.completed),
                "danger" => autopilot
                    .as_ref()
                    .is_some_and(|ap| ap.reflex_active.is_some()),
                _ => false,
            };
            if triggered {
                woke_reason = Some(cond.clone());
                break;
            }
        }

        if woke_reason.is_none() && time.elapsed_secs_f64() >= pending.target_elapsed {
            woke_reason = Some("elapsed".to_string());
        }

        if let Some(reason) = woke_reason {
            time.pause();
            let _ = pending.reply.send(TimeControlResponse {
                ok: true,
                paused: time.is_paused(),
                elapsed_secs: time.elapsed_secs_f64(),
                woke_reason: reason,
            });
        } else {
            state.pending_advance = Some(pending);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_time_control_rejects_invalid_and_clamps_huge_advance() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            assert!(
                validate_time_control_request(&TimeControlRequest::Advance {
                    seconds: bad,
                    wake_on: None,
                })
                .is_err()
            );
            assert!(
                validate_time_control_request(&TimeControlRequest::SetSpeed { speed: bad }).is_err()
            );
        }

        assert!(
            validate_time_control_request(&TimeControlRequest::Advance {
                seconds: 1e30,
                wake_on: None,
            })
            .is_ok()
        );
        assert_eq!(clamp_advance_secs(1e30), MAX_ADVANCE_SECS);
        assert_eq!(clamp_advance_secs(10.0), 10.0);
    }

    #[test]
    fn handle_time_control_rejects_invalid_and_clamps_huge_values_without_panicking() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<AgentCommandQueues>()
            .init_resource::<AgentTimeState>()
            .insert_resource(State::new(UIContextState::InGame))
            .insert_resource(State::new(SimulationState::Ready))
            .add_systems(Update, handle_time_control);

        let mut receivers = Vec::new();
        for req in [
            TimeControlRequest::SetSpeed { speed: f32::NAN },
            TimeControlRequest::SetSpeed {
                speed: f32::INFINITY,
            },
            TimeControlRequest::SetSpeed { speed: -1.0 },
            TimeControlRequest::SetSpeed { speed: 1e30 },
            TimeControlRequest::Advance {
                seconds: f32::NAN,
                wake_on: None,
            },
            TimeControlRequest::Advance {
                seconds: -1.0,
                wake_on: None,
            },
            TimeControlRequest::Advance {
                seconds: 1e30,
                wake_on: None,
            },
        ] {
            let (tx, rx) = oneshot::channel();
            app.world_mut()
                .resource_mut::<AgentCommandQueues>()
                .time_controls
                .push_back((req, tx));
            receivers.push(rx);
        }

        app.update();

        assert!(!receivers[0].try_recv().unwrap().ok);
        assert!(!receivers[1].try_recv().unwrap().ok);
        assert!(!receivers[2].try_recv().unwrap().ok);
        let speed_huge = receivers[3].try_recv().unwrap();
        assert!(speed_huge.ok);
        assert!(
            app.world().resource::<Time<Virtual>>().relative_speed() <= MAX_RELATIVE_SPEED
        );
        assert!(!receivers[4].try_recv().unwrap().ok);
        assert!(!receivers[5].try_recv().unwrap().ok);
        let pending = app
            .world()
            .resource::<AgentTimeState>()
            .pending_advance
            .as_ref()
            .expect("clamped advance pending");
        assert!(pending.target_elapsed.is_finite());
        assert!(pending.target_elapsed <= MAX_ADVANCE_SECS as f64 + 1.0);
    }
}
