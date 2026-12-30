use crate::audio_capture::{AudioCaptureRingBuffer, export_pcm_snap};
use crate::debug_ghost::DebugGhostSnapshot;
use crate::debug_weather::{DebugWeatherRequest, DebugWeatherResponse};
use crate::time_control::{clamp_advance_secs, validate_time_control_request};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bevy::prelude::*;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;
use unagent_core::{
    ActionResponse, AudioSnapRequest, AutopilotGoal, AutopilotStatus, PlayerAction,
    PlayerPerception, ScreenshotRequest, ScreenshotResponse, TimeControlRequest,
    TimeControlResponse, TimelineResponse,
};

pub(crate) enum AgentCommand {
    GetPerception(oneshot::Sender<PlayerPerception>),
    Act(PlayerAction, oneshot::Sender<ActionResponse>),
    Screenshot(
        ScreenshotRequest,
        oneshot::Sender<Result<ScreenshotResponse, String>>,
    ),
    TimeControl(TimeControlRequest, oneshot::Sender<TimeControlResponse>),
    GetAutopilot(oneshot::Sender<AutopilotStatus>),
    SetAutopilot(AutopilotGoal, oneshot::Sender<AutopilotStatus>),
    GetTimeline {
        since_seq: u64,
        reply: oneshot::Sender<TimelineResponse>,
    },
    GetDebugGhost(oneshot::Sender<DebugGhostSnapshot>),
    DebugWeather(DebugWeatherRequest, oneshot::Sender<DebugWeatherResponse>),
}

#[derive(Resource)]
pub(crate) struct AgentBridgeResource {
    pub(crate) rx: crossbeam_channel::Receiver<AgentCommand>,
}

#[derive(Resource, Default)]
pub(crate) struct AgentCommandQueues {
    pub(crate) perception: VecDeque<oneshot::Sender<PlayerPerception>>,
    pub(crate) actions: VecDeque<(PlayerAction, oneshot::Sender<ActionResponse>)>,
    pub(crate) screenshots: VecDeque<(
        ScreenshotRequest,
        oneshot::Sender<Result<ScreenshotResponse, String>>,
    )>,
    pub(crate) time_controls: VecDeque<(TimeControlRequest, oneshot::Sender<TimeControlResponse>)>,
    pub(crate) autopilot_get: VecDeque<oneshot::Sender<AutopilotStatus>>,
    pub(crate) autopilot_set: VecDeque<(AutopilotGoal, oneshot::Sender<AutopilotStatus>)>,
    pub(crate) timeline_get: VecDeque<(u64, oneshot::Sender<TimelineResponse>)>,
    pub(crate) debug_ghost: VecDeque<oneshot::Sender<DebugGhostSnapshot>>,
    pub(crate) debug_weather:
        VecDeque<(DebugWeatherRequest, oneshot::Sender<DebugWeatherResponse>)>,
}

#[derive(Clone)]
struct BridgeState {
    tx: crossbeam_channel::Sender<AgentCommand>,
    audio_buffer: Option<Arc<Mutex<AudioCaptureRingBuffer>>>,
}

pub(crate) fn spawn_http_bridge(
    port: u16,
    tx: crossbeam_channel::Sender<AgentCommand>,
    audio_buffer: Option<Arc<Mutex<AudioCaptureRingBuffer>>>,
) {
    let state = BridgeState { tx, audio_buffer };

    std::thread::Builder::new()
        .name(format!("unagent-http-{}", port))
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    error!("Failed to build tokio runtime for agent HTTP bridge: {}", e);
                    return;
                }
            };

            rt.block_on(async move {
                let app = Router::new()
                    .route("/health", get(health_handler))
                    .route("/perception", get(perception_handler))
                    .route("/act", post(act_handler))
                    .route("/screenshot", post(screenshot_handler))
                    .route("/audio/snap", post(audio_snap_handler))
                    .route("/time", post(time_handler))
                    .route(
                        "/autopilot",
                        get(get_autopilot_handler).post(set_autopilot_handler),
                    )
                    .route("/timeline", get(get_timeline_handler))
                    .route("/debug/ghost", get(debug_ghost_handler))
                    .route("/debug/weather", post(debug_weather_handler))
                    .with_state(state);

                let addr = SocketAddr::from(([127, 0, 0, 1], port));
                let listener = match tokio::net::TcpListener::bind(addr).await {
                    Ok(l) => l,
                    Err(e) => {
                        error!("Failed to bind agent HTTP bridge on {}: {}", addr, e);
                        return;
                    }
                };

                info!("Unhaunter agent HTTP bridge listening on http://{}", addr);
                if let Err(e) = axum::serve(listener, app).await {
                    error!("Agent HTTP bridge server exited with error: {}", e);
                }
            });
        })
        .expect("failed to spawn agent HTTP bridge thread");
}

async fn health_handler() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

async fn perception_handler(State(state): State<BridgeState>) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::GetPerception(reply_tx))
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(perception)) => (StatusCode::OK, Json(perception)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(StatusCode::GATEWAY_TIMEOUT, "perception request timed out"),
    }
}

async fn act_handler(
    State(state): State<BridgeState>,
    Json(action): Json<PlayerAction>,
) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state.tx.send(AgentCommand::Act(action, reply_tx)).is_err() {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(StatusCode::GATEWAY_TIMEOUT, "action request timed out"),
    }
}

async fn screenshot_handler(
    State(state): State<BridgeState>,
    Json(req): Json<ScreenshotRequest>,
) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::Screenshot(req, reply_tx))
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(Ok(resp))) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Ok(Err(err))) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(StatusCode::GATEWAY_TIMEOUT, "screenshot request timed out"),
    }
}

async fn audio_snap_handler(
    State(state): State<BridgeState>,
    Json(req): Json<AudioSnapRequest>,
) -> Response {
    let Some(buffer) = state.audio_buffer else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "audio capture is not enabled (start with --agent-audio-capture)",
        );
    };

    let (samples, sample_rate, channels) = {
        let guard = buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            guard.extract_last_secs(req.seconds),
            guard.sample_rate(),
            guard.channels(),
        )
    };

    match tokio::task::spawn_blocking(move || {
        export_pcm_snap(&samples, sample_rate, channels, &req)
    })
    .await
    {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(err)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err),
        Err(err) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("audio snap task failed: {}", err),
        ),
    }
}

async fn time_handler(
    State(state): State<BridgeState>,
    Json(mut req): Json<TimeControlRequest>,
) -> Response {
    if let Err(msg) = validate_time_control_request(&req) {
        return error_response(StatusCode::BAD_REQUEST, &msg);
    }

    let timeout_secs = match &mut req {
        TimeControlRequest::Advance { seconds, .. } => {
            *seconds = clamp_advance_secs(*seconds);
            *seconds as f64 + 30.0
        }
        _ => 15.0,
    };

    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::TimeControl(req, reply_tx))
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs_f64(timeout_secs), reply_rx).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "time control request timed out",
        ),
    }
}

async fn get_autopilot_handler(State(state): State<BridgeState>) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state.tx.send(AgentCommand::GetAutopilot(reply_tx)).is_err() {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(status)) => (StatusCode::OK, Json(status)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "autopilot status request timed out",
        ),
    }
}

async fn set_autopilot_handler(
    State(state): State<BridgeState>,
    Json(goal): Json<AutopilotGoal>,
) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::SetAutopilot(goal, reply_tx))
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(status)) => (StatusCode::OK, Json(status)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "set autopilot request timed out",
        ),
    }
}

#[derive(Deserialize)]
struct TimelineQuery {
    since_seq: Option<u64>,
}

async fn get_timeline_handler(
    State(state): State<BridgeState>,
    Query(query): Query<TimelineQuery>,
) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::GetTimeline {
            since_seq: query.since_seq.unwrap_or(0),
            reply: reply_tx,
        })
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(StatusCode::GATEWAY_TIMEOUT, "timeline request timed out"),
    }
}

async fn debug_ghost_handler(State(state): State<BridgeState>) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::GetDebugGhost(reply_tx))
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(snapshot)) => (StatusCode::OK, Json(snapshot)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(StatusCode::GATEWAY_TIMEOUT, "debug ghost request timed out"),
    }
}

async fn debug_weather_handler(
    State(state): State<BridgeState>,
    Json(req): Json<DebugWeatherRequest>,
) -> Response {
    let (reply_tx, reply_rx) = oneshot::channel();
    if state
        .tx
        .send(AgentCommand::DebugWeather(req, reply_tx))
        .is_err()
    {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "agent bridge closed");
    }

    match tokio::time::timeout(Duration::from_secs(15), reply_rx).await {
        Ok(Ok(resp)) => (StatusCode::OK, Json(resp)).into_response(),
        Ok(Err(_)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "reply channel dropped"),
        Err(_) => error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "debug weather request timed out",
        ),
    }
}

fn error_response(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn time_handler_rejects_invalid_floats_and_clamps_huge_advance() {
        let (tx, rx) = crossbeam_channel::bounded(8);
        let state = BridgeState {
            tx,
            audio_buffer: None,
        };

        for bad_req in [
            TimeControlRequest::Advance {
                seconds: f32::NAN,
                wake_on: None,
            },
            TimeControlRequest::Advance {
                seconds: f32::INFINITY,
                wake_on: None,
            },
            TimeControlRequest::Advance {
                seconds: -1.0,
                wake_on: None,
            },
            TimeControlRequest::SetSpeed { speed: f32::NAN },
            TimeControlRequest::SetSpeed {
                speed: f32::INFINITY,
            },
            TimeControlRequest::SetSpeed { speed: -1.0 },
        ] {
            let resp = time_handler(State(state.clone()), Json(bad_req)).await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        }
        assert!(rx.is_empty());

        // Huge finite Advance (1e30) clamps to MAX_ADVANCE_SECS without panicking Duration::from_secs_f64.
        let responder = std::thread::spawn(move || {
            if let Ok(AgentCommand::TimeControl(
                TimeControlRequest::Advance { seconds, .. },
                reply,
            )) = rx.recv()
            {
                assert_eq!(seconds, crate::time_control::MAX_ADVANCE_SECS);
                let _ = reply.send(TimeControlResponse {
                    ok: true,
                    paused: false,
                    elapsed_secs: 0.0,
                    woke_reason: "elapsed".to_string(),
                });
            }
        });
        let resp = time_handler(
            State(state),
            Json(TimeControlRequest::Advance {
                seconds: 1e30,
                wake_on: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        responder.join().unwrap();
    }
}
