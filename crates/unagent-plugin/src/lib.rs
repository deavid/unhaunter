mod actions;
mod audio_capture;
mod autopilot;
mod debug_ghost;
mod http_bridge;
mod perception;
mod screenshot;
pub mod theo;
mod time_control;
mod timeline;

pub use audio_capture::{
    AudioCaptureResource, AudioCaptureRingBuffer, CapturingAudioBackend, CapturingAudioConfig,
    export_audio_snap,
};

use actions::{
    AgentActionState, handle_agent_actions, inject_pending_button_presses,
    inject_pending_key_presses,
};
use autopilot::AutopilotState;
use bevy::prelude::*;
use debug_ghost::{handle_debug_ghost_requests, record_match_telemetry};
use http_bridge::{AgentBridgeResource, AgentCommand, AgentCommandQueues, spawn_http_bridge};
use perception::{RecentAudioLog, handle_perception_requests, record_audio_events};
use screenshot::handle_screenshot_requests;
use time_control::{AgentTimeState, handle_time_control};
use timeline::{
    MissionTimeline, TimelineTracker, handle_timeline_requests, record_timeline_events,
    reset_timeline_on_enter_ingame,
};
use uncommon_states_core::UIContextState;

/// Bevy plugin exposing a local HTTP bridge for fair autonomous player perception,
/// input/UI actions, screenshots, audio capture snapshots, and virtual-time control.
pub struct UnhaunterAgentPlugin {
    pub port: u16,
}

impl Plugin for UnhaunterAgentPlugin {
    fn build(&self, app: &mut App) {
        let (tx, rx) = crossbeam_channel::unbounded::<AgentCommand>();
        let audio_buffer = app
            .world()
            .get_resource::<AudioCaptureResource>()
            .map(|r| r.0.clone());

        spawn_http_bridge(self.port, tx, audio_buffer);

        app.init_resource::<RecentAudioLog>()
            .init_resource::<AgentActionState>()
            .init_resource::<AgentTimeState>()
            .init_resource::<AgentCommandQueues>()
            .init_resource::<AutopilotState>()
            .init_resource::<autopilot::radio::AutopilotRadioState>()
            .init_resource::<theo::blueprint::ArchitecturalBlueprint>()
            .init_resource::<theo::belief::WorldBelief>()
            .init_resource::<theo::runner::TheoV3State>()
            .init_resource::<MissionTimeline>()
            .init_resource::<TimelineTracker>()
            .insert_resource(AgentBridgeResource { rx })
            .add_systems(
                OnEnter(UIContextState::InGame),
                reset_timeline_on_enter_ingame,
            )
            .add_systems(
                OnExit(UIContextState::InGame),
                theo::runner::reset_theo_v3_on_exit_ingame,
            )
            .add_systems(
                PreUpdate,
                (
                    inject_pending_key_presses.after(bevy::input::InputSystems),
                    inject_pending_button_presses.after(bevy::ui::UiSystems::Focus),
                ),
            )
            .add_systems(
                Update,
                (
                    (
                        drain_agent_commands,
                        autopilot::memory::update_investigator_memory
                            .run_if(theo::runner::theo_v3_disabled),
                        autopilot::tactics::tick_autopilot
                            .run_if(theo::runner::theo_v3_disabled),
                        autopilot::radio::tick_autopilot_radio
                            .run_if(theo::runner::theo_v3_disabled),
                        theo::runner::update_theo_v3_belief
                            .run_if(theo::runner::theo_v3_enabled),
                        theo::runner::tick_theo_v3_director
                            .run_if(theo::runner::theo_v3_enabled),
                        handle_agent_actions,
                    )
                        .chain()
                        .in_set(uninput_core::PlayerInputSet)
                        .after(uninput_core::PlayerInputCollectSet),
                    (
                        record_audio_events,
                        record_timeline_events,
                        handle_perception_requests,
                        handle_timeline_requests,
                        handle_debug_ghost_requests,
                        handle_screenshot_requests,
                        handle_time_control,
                    )
                        .chain()
                        .after(uninput_core::PlayerInputSet),
                ),
            );
    }
}

/// Server-only Bevy plugin exposing `GET /health` and `GET /debug/ghost`
/// on a dedicated server without requiring UI, input, audio, or render plugins.
pub struct UnhaunterDebugServerPlugin {
    pub port: u16,
}

impl Plugin for UnhaunterDebugServerPlugin {
    fn build(&self, app: &mut App) {
        let (tx, rx) = crossbeam_channel::unbounded::<AgentCommand>();
        spawn_http_bridge(self.port, tx, None);

        app.init_resource::<AgentCommandQueues>()
            .insert_resource(AgentBridgeResource { rx })
            .add_systems(
                Update,
                (
                    drain_debug_server_commands,
                    handle_debug_ghost_requests,
                    record_match_telemetry,
                )
                    .chain(),
            );
    }
}

fn drain_debug_server_commands(
    bridge: Res<AgentBridgeResource>,
    mut queues: ResMut<AgentCommandQueues>,
) {
    while let Ok(cmd) = bridge.rx.try_recv() {
        if let AgentCommand::GetDebugGhost(reply) = cmd {
            queues.debug_ghost.push_back(reply);
        }
    }
}

fn drain_agent_commands(
    bridge: Res<AgentBridgeResource>,
    mut queues: ResMut<AgentCommandQueues>,
) {
    while let Ok(cmd) = bridge.rx.try_recv() {
        match cmd {
            AgentCommand::GetPerception(reply) => queues.perception.push_back(reply),
            AgentCommand::Act(action, reply) => queues.actions.push_back((action, reply)),
            AgentCommand::Screenshot(req, reply) => queues.screenshots.push_back((req, reply)),
            AgentCommand::TimeControl(req, reply) => queues.time_controls.push_back((req, reply)),
            AgentCommand::GetAutopilot(reply) => queues.autopilot_get.push_back(reply),
            AgentCommand::SetAutopilot(goal, reply) => {
                queues.autopilot_set.push_back((goal, reply))
            }
            AgentCommand::GetTimeline { since_seq, reply } => {
                queues.timeline_get.push_back((since_seq, reply))
            }
            AgentCommand::GetDebugGhost(reply) => queues.debug_ghost.push_back(reply),
        }
    }
}
