use crate::state::{HubState, PendingRoomCreation};
use axum::{
    Json,
    extract::{FromRequestParts, Path, Query, State},
    http::{HeaderMap, StatusCode, request::Parts},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use sha2::Digest;
use unhub_client::protocol::{
    CreateRoomRequest, CreateRoomResponse, HealthResponse, HubError, JoinRoomRequest,
    JoinRoomResponse, MultiplayerStatus, PingRequest, PingResponse, ProcManMessage,
};
use unhub_client::tickets::{ConnectionTicket, encode_ticket};
use unhub_client::{generate_room_code, generate_room_secret};

pub(crate) struct OptionalConnectInfo(pub Option<std::net::SocketAddr>);

impl<S> FromRequestParts<S> for OptionalConnectInfo
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let addr =
            axum::extract::ConnectInfo::<std::net::SocketAddr>::from_request_parts(parts, state)
                .await
                .ok()
                .map(|c| c.0);
        Ok(Self(addr))
    }
}

/// Extract the client IP address from trusted proxy headers or socket peer info.
///
/// Only trusts `X-Forwarded-For` when `trust_proxy_headers` is enabled and the socket
/// peer (when present) is loopback. Uses the **rightmost** non-empty entry (the hop
/// appended by Caddy's `reverse_proxy`) rather than the leftmost client-spoofable entry
/// or `X-Real-IP` (which bare Caddy `reverse_proxy` does not set or strip).
pub(crate) fn extract_client_ip_addr(
    headers: &HeaderMap,
    peer_ip: Option<std::net::IpAddr>,
    trust_proxy_headers: bool,
) -> Option<std::net::IpAddr> {
    let allow_proxy_headers = trust_proxy_headers && peer_ip.is_none_or(|ip| ip.is_loopback());
    if allow_proxy_headers
        && let Some(xff_ip) = headers
            .get("X-Forwarded-For")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.rsplit(',').map(str::trim).find(|part| !part.is_empty()))
            .and_then(|s| s.parse::<std::net::IpAddr>().ok())
    {
        return Some(xff_ip);
    }

    peer_ip
}

/// Extract a string key identifying the client IP, falling back to `"unknown"`
/// when neither trusted proxy headers nor `ConnectInfo` provide an address.
pub(crate) fn extract_client_ip(
    headers: &HeaderMap,
    peer_ip: Option<std::net::IpAddr>,
    trust_proxy_headers: bool,
) -> String {
    extract_client_ip_addr(headers, peer_ip, trust_proxy_headers)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Format a raw IP string and port into the `IP:port` / `[IPv6]:port` form.
fn format_addr_with_port(ip: &str, port: u16) -> String {
    if ip.contains(':') {
        format!("[{}]:{}", ip, port)
    } else {
        format!("{}:{}", ip, port)
    }
}

fn infer_channel(version: &str) -> &'static str {
    if version.contains("-beta") {
        "beta"
    } else if version.ends_with("-alpha") {
        "alpha"
    } else if version.ends_with("-dev") {
        "dev"
    } else {
        "stable"
    }
}

fn is_stable_version(version: &str) -> bool {
    !version.contains('-')
}

fn entry_matches_client_pool(
    entry_version: &str,
    client_channel: &str,
    client_version: &str,
    client_hash: &str,
    entry_hash: &str,
) -> bool {
    match client_channel {
        "dev" | "alpha" => entry_version == client_version && entry_hash == client_hash,
        "beta" => {
            entry_hash == client_hash && matches!(infer_channel(entry_version), "beta" | "stable")
        }
        _ => entry_hash == client_hash && infer_channel(entry_version) == "stable",
    }
}

fn parse_semver(version: &str) -> Option<semver::Version> {
    let normalized = version.trim().trim_start_matches('v');
    match semver::Version::parse(normalized) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!("Failed to parse semver '{}': {}", version, e);
            None
        }
    }
}

fn is_valid_version_string(version: &str) -> bool {
    if version.is_empty() || version.len() > 128 {
        return false;
    }

    version
        .chars()
        .all(|c| matches!(c, 'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '/' | '_' | ':' | '.'))
}

fn evaluate_client_status(
    state: &HubState,
    client_version: &str,
    client_hash: &str,
) -> (MultiplayerStatus, Option<String>) {
    let client_channel = infer_channel(client_version);
    let client_semver = parse_semver(client_version);

    let mut has_server = false;
    let mut best_pool_match: Option<(String, semver::Version)> = None;
    let mut best_stable: Option<(String, semver::Version)> = None;

    for pm in state.procmans.iter() {
        for entry in &pm.library {
            if entry_matches_client_pool(
                &entry.version,
                client_channel,
                client_version,
                client_hash,
                &entry.protocol_hash,
            ) {
                has_server = true;
                if let Some(v) = parse_semver(&entry.version) {
                    let replace = best_pool_match
                        .as_ref()
                        .map(|(_, current)| v > *current)
                        .unwrap_or(true);
                    if replace {
                        best_pool_match = Some((entry.version.clone(), v));
                    }
                }
            }

            if is_stable_version(&entry.version)
                && let Some(v) = parse_semver(&entry.version)
            {
                let replace = best_stable
                    .as_ref()
                    .map(|(_, current)| v > *current)
                    .unwrap_or(true);
                if replace {
                    best_stable = Some((entry.version.clone(), v));
                }
            }
        }
    }

    if let Some(client_semver) = client_semver {
        // 1. Newer version in the same compatible pool (same hash group).
        if let Some((best_pool_version, best_pool_semver)) = &best_pool_match
            && *best_pool_semver > client_semver
        {
            return (
                MultiplayerStatus::UpdateAvailable,
                Some(best_pool_version.clone()),
            );
        }

        // 2. Newer stable version overall: recommend upgrade if old hash is
        // still served; otherwise caller will get Unsupported below.
        if let Some((best_stable_version, best_stable_semver)) = &best_stable
            && *best_stable_semver > client_semver
            && has_server
        {
            return (
                MultiplayerStatus::UpdateRecommended,
                Some(best_stable_version.clone()),
            );
        }

        // 3. Stable and still served with no newer stable available.
        if client_channel == "stable" && has_server {
            return (MultiplayerStatus::UpToDate, None);
        }
    } else {
        tracing::warn!(
            "Client version '{}' is not semver-parseable; using degraded ping status logic",
            client_version
        );
    }

    if has_server {
        (MultiplayerStatus::UpToDate, None)
    } else {
        (MultiplayerStatus::Unsupported, None)
    }
}

pub(crate) async fn ping(
    State(state): State<HubState>,
    Json(payload): Json<PingRequest>,
) -> Json<PingResponse> {
    if payload.installation_id.is_nil() || !is_valid_version_string(&payload.version) {
        return Json(PingResponse {
            ok: false,
            online_players_estimate: state.active_players.entry_count() as usize,
            multiplayer_status: MultiplayerStatus::Unsupported,
            upgrade_version: None,
        });
    }

    if let Some(existing_session) = state.active_sessions.get(&payload.installation_id)
        && existing_session != payload.session_id
        && state.player_to_room.contains_key(&payload.installation_id)
    {
        return Json(PingResponse {
            ok: true,
            online_players_estimate: state.active_players.entry_count() as usize,
            multiplayer_status: MultiplayerStatus::Conflict,
            upgrade_version: None,
        });
    }

    state.active_players.insert(payload.installation_id, ());
    state
        .active_sessions
        .insert(payload.installation_id, payload.session_id);
    state
        .players_1h
        .insert(payload.installation_id, payload.version.clone());
    state
        .players_24h
        .insert(payload.installation_id, payload.version.clone());
    state.active_players.run_pending_tasks();
    state.players_1h.run_pending_tasks();
    state.players_24h.run_pending_tasks();

    let (multiplayer_status, upgrade_version) =
        evaluate_client_status(&state, &payload.version, &payload.protocol_hash);

    Json(PingResponse {
        ok: true,
        online_players_estimate: state.active_players.entry_count() as usize,
        multiplayer_status,
        upgrade_version,
    })
}

pub(crate) async fn health(State(state): State<HubState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        hub_version: env!("CARGO_PKG_VERSION").to_string(),
        uptime_seconds: state.start_time.elapsed().as_secs(),
    })
}

#[derive(serde::Deserialize, Default)]
pub(crate) struct ListRoomsQuery {
    #[serde(default)]
    pub include_private: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct PublicRoomInfo {
    pub code: String,
    pub game_version: String,
    pub state: unhub_client::protocol::RoomState,
    pub player_count: u8,
    /// Defaults to `false` (private). Hook for future public matchmaking rooms.
    #[serde(default)]
    pub is_public: bool,
}

pub(crate) async fn list_rooms(
    State(state): State<HubState>,
    Query(query): Query<ListRoomsQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<PublicRoomInfo>>, StatusCode> {
    if query.include_private {
        // Gate (a): startup opt-in env var (off by default).
        if !state.debug_rooms_enabled {
            return Err(StatusCode::NOT_FOUND);
        }
        // Gate (b) + (c): caller must present matching X-Unhub-Debug-Key boot secret.
        let provided = headers
            .get("X-Unhub-Debug-Key")
            .and_then(|v| v.to_str().ok());
        match (&state.debug_rooms_key, provided) {
            (Some(expected), Some(got)) if got == expected => {}
            _ => return Err(StatusCode::FORBIDDEN),
        }
    }

    let mut rooms: Vec<PublicRoomInfo> = state
        .rooms
        .iter()
        .filter_map(|entry| {
            let r = entry.value();
            let is_public = state
                .room_is_public
                .get(&r.code)
                .map(|v| *v)
                .unwrap_or(false);
            if !query.include_private && !is_public {
                return None;
            }
            Some(PublicRoomInfo {
                code: r.code.clone(),
                game_version: r.game_version.clone(),
                state: r.state,
                player_count: r.player_count,
                is_public,
            })
        })
        .collect();
    rooms.sort_by(|a, b| a.code.cmp(&b.code));
    Ok(Json(rooms))
}

pub(crate) async fn challenge(
    State(state): State<HubState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<unhub_client::protocol::ChallengeRequest>,
) -> Result<Json<unhub_client::protocol::ChallengeResponse>, (StatusCode, Json<HubError>)> {
    let config = state.config.read().await;

    // Check ban list
    if config.banned_uuids.contains(&payload.player_uuid) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(HubError {
                error: "banned".to_string(),
                message: "Banned".to_string(),
            }),
        ));
    }

    // Extract IP (same logic as create_room)
    let client_ip = extract_client_ip_addr(&headers, Some(addr.ip()), config.trust_proxy_headers)
        .unwrap_or(addr.ip());

    // Enforce max 2 outstanding nonces per UUID and IP
    let mut uuid_count = 0;
    let mut ip_count = 0;
    let mut expired_nonces = Vec::new();
    let now = std::time::Instant::now();

    for entry in state.nonces.iter() {
        if now.duration_since(entry.issued_at).as_secs() > 10 {
            expired_nonces.push(entry.key().clone());
            continue;
        }
        if entry.player_uuid == payload.player_uuid {
            uuid_count += 1;
        }
        if entry.client_ip == client_ip {
            ip_count += 1;
        }
    }

    for nonce in expired_nonces {
        state.nonces.remove(&nonce);
    }

    if uuid_count >= 2 || ip_count >= 2 {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(HubError {
                error: "rate_limited".to_string(),
                message: "Too many challenges".to_string(),
            }),
        ));
    }

    let nonce = uuid::Uuid::new_v4().to_string();
    state.nonces.insert(
        nonce.clone(),
        crate::state::NonceEntry {
            player_uuid: payload.player_uuid,
            client_ip,
            issued_at: std::time::Instant::now(),
        },
    );

    Ok(Json(unhub_client::protocol::ChallengeResponse {
        nonce,
        difficulty: config.pow_difficulty,
    }))
}

pub(crate) async fn create_room(
    State(state): State<HubState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<CreateRoomRequest>,
) -> Result<Json<CreateRoomResponse>, (StatusCode, Json<HubError>)> {
    let config = state.config.read().await;
    if let Some(existing_code) = state
        .player_to_room
        .get(&payload.player_uuid)
        .map(|entry| entry.value().clone())
    {
        if state.rooms.contains_key(&existing_code) {
            return Err((
                StatusCode::CONFLICT,
                Json(HubError {
                    error: "already_in_room".to_string(),
                    message: "You are already in an active room.".to_string(),
                }),
            ));
        }
        tracing::warn!(
            "Auto-healing stale player_to_room entry for {} -> {}",
            payload.player_uuid,
            existing_code
        );
        state.player_to_room.remove(&payload.player_uuid);
    }
    if config.banned_uuids.contains(&payload.player_uuid) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(HubError {
                error: "banned".to_string(),
                message: "You are banned from Hub services.".to_string(),
            }),
        ));
    }

    let client_ip = extract_client_ip_addr(&headers, Some(addr.ip()), config.trust_proxy_headers)
        .unwrap_or(addr.ip());

    if let Some(rooms) = state.rooms_by_ip.get(&client_ip)
        && rooms.len() >= config.max_rooms_per_ip
    {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(HubError {
                error: "room_cap_exceeded".to_string(),
                message: "You have reached the maximum number of active rooms.".to_string(),
            }),
        ));
    }

    let entry = state.nonces.remove(&payload.nonce).map(|(_, v)| v).ok_or((
        StatusCode::BAD_REQUEST,
        Json(HubError {
            error: "invalid_pow".to_string(),
            message: "Invalid or expired nonce".to_string(),
        }),
    ))?;

    if entry.player_uuid != payload.player_uuid || entry.client_ip != client_ip {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(HubError {
                error: "invalid_pow".to_string(),
                message: "Nonce mismatch".to_string(),
            }),
        ));
    }

    if entry.issued_at.elapsed().as_secs() > 10 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(HubError {
                error: "invalid_pow".to_string(),
                message: "Nonce expired".to_string(),
            }),
        ));
    }

    let candidate = format!("{}:{}", payload.nonce, payload.solution);
    let hash = sha2::Sha256::digest(candidate.as_bytes());
    let mut zero_bits = 0;
    for byte in hash {
        if byte == 0 {
            zero_bits += 8;
        } else {
            zero_bits += byte.leading_zeros();
            break;
        }
    }

    if zero_bits < config.pow_difficulty {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(HubError {
                error: "invalid_pow".to_string(),
                message: "Incorrect solution".to_string(),
            }),
        ));
    }

    // Select ProcMan by protocol hash, preferring the candidate that reports
    // the highest semver among versions allowed by channel-boundary rules.
    let client_channel = infer_channel(&payload.game_version);
    let mut selected: Option<(
        tokio::sync::mpsc::UnboundedSender<ProcManMessage>,
        Vec<String>,
        String,
        uuid::Uuid,
        String,
        String,
        Option<semver::Version>,
    )> = None;

    for pm in state.procmans.iter() {
        let mut best_target_version: Option<String> = None;
        let mut pm_best_semver: Option<semver::Version> = None;

        for entry in &pm.library {
            if !entry_matches_client_pool(
                &entry.version,
                client_channel,
                &payload.game_version,
                &payload.protocol_hash,
                &entry.protocol_hash,
            ) {
                continue;
            }

            if let Some(v) = parse_semver(&entry.version) {
                let replace = pm_best_semver
                    .as_ref()
                    .map(|current| v > *current)
                    .unwrap_or(true);
                if replace {
                    pm_best_semver = Some(v);
                    best_target_version = Some(entry.version.clone());
                }
            } else if best_target_version.is_none() {
                best_target_version = Some(entry.version.clone());
            }
        }

        let Some(target_version) = best_target_version else {
            continue;
        };

        let candidate = (
            pm.tx.clone(),
            pm.public_addrs.clone(),
            pm.public_hostname.clone(),
            *pm.key(),
            pm.ticket_hmac_secret.clone(),
            target_version,
            pm_best_semver,
        );

        let should_replace = match &selected {
            None => true,
            Some((_, _, _, _, _, _, selected_semver)) => match (&candidate.6, selected_semver) {
                (Some(candidate_v), Some(selected_v)) => candidate_v > selected_v,
                (Some(_), None) => true,
                _ => false,
            },
        };

        if should_replace {
            selected = Some(candidate);
        }
    }

    let (tx, public_addrs, public_hostname, pm_uuid, ticket_hmac_secret, target_version, _) =
        selected.ok_or((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(HubError {
                error: "no_capacity".to_string(),
                message: format!(
                    "No compatible server available for client version {} (hash {}).",
                    payload.game_version, payload.protocol_hash
                ),
            }),
        ))?;

    // Generate a unique room code, retrying on collision (bounded to avoid
    // infinite loops from bugs in the RNG or an overly full code space).
    let room_code = (0..10)
        .map(|_| generate_room_code())
        .find(|candidate| !state.rooms.contains_key(candidate))
        .ok_or((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(HubError {
                error: "code_exhausted".to_string(),
                message: "Failed to generate a unique room code after 10 attempts.".to_string(),
            }),
        ))?;
    let secret = generate_room_secret();

    struct PendingRoomGuard<'a> {
        state: &'a HubState,
        room_code: &'a str,
        active: bool,
    }

    impl Drop for PendingRoomGuard<'_> {
        fn drop(&mut self) {
            if self.active {
                self.state.pending_creations.remove(self.room_code);
                self.state.remove_room(self.room_code);
            }
        }
    }

    state
        .rooms_by_ip
        .entry(client_ip)
        .or_default()
        .push(room_code.clone());
    state.room_to_ip.insert(room_code.clone(), client_ip);

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    state.pending_creations.insert(
        room_code.clone(),
        PendingRoomCreation {
            server_id: pm_uuid,
            tx: ready_tx,
        },
    );
    let mut guard = PendingRoomGuard {
        state: &state,
        room_code: &room_code,
        active: true,
    };

    // Ask ProcMan to create the room
    if tx
        .send(ProcManMessage::CreateRoom {
            room_code: room_code.clone(),
            secret: secret.clone(),
            target_version,
        })
        .is_err()
    {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(HubError {
                error: "internal_error".to_string(),
                message: "Failed to communicate with process manager.".to_string(),
            }),
        ));
    }

    // Wait for RoomReady or CreateRoomFailed (timeout 5s)
    let room = match tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx).await {
        Ok(Ok(Ok(room))) => room,
        Ok(Ok(Err(reason))) => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(HubError {
                    error: "create_room_failed".to_string(),
                    message: format!("Server allocation failed: {}", reason),
                }),
            ));
        }
        Ok(Err(_)) => {
            return Err((
                StatusCode::BAD_GATEWAY,
                Json(HubError {
                    error: "procman_disconnected".to_string(),
                    message: "Process manager disconnected before room allocation completed."
                        .to_string(),
                }),
            ));
        }
        Err(_) => {
            return Err((
                StatusCode::GATEWAY_TIMEOUT,
                Json(HubError {
                    error: "timeout".to_string(),
                    message: "Timed out waiting for server allocation.".to_string(),
                }),
            ));
        }
    };

    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 300; // 5 mins

    let ticket_data = ConnectionTicket {
        room_code: room_code.clone(),
        installation_id: pm_uuid,
        player_uuid: payload.player_uuid,
        exp,
    };

    let raw_ticket = encode_ticket(&ticket_data, &ticket_hmac_secret).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(HubError {
                error: "ticket_error".to_string(),
                message: format!("Failed to encode connection ticket: {}", e),
            }),
        )
    })?;

    guard.active = false;
    drop(guard);
    let ticket = B64.encode(raw_ticket);
    let addrs = public_addrs
        .iter()
        .map(|ip| format_addr_with_port(ip, room.port))
        .collect();
    Ok(Json(CreateRoomResponse {
        code: room_code,
        addrs,
        server_hostname: public_hostname,
        secret: room.secret,
        ticket,
        cert_hash: room.cert_hash,
    }))
}

pub(crate) async fn join_room(
    State(state): State<HubState>,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    headers: HeaderMap,
    Path(code): Path<String>,
    Json(payload): Json<JoinRoomRequest>,
) -> Result<Json<JoinRoomResponse>, (StatusCode, Json<HubError>)> {
    let trust_proxy_headers = state.config.read().await.trust_proxy_headers;
    let client_ip = extract_client_ip(&headers, peer_addr.map(|a| a.ip()), trust_proxy_headers);
    if let Err(message) = state.check_join_rate_limit(&client_ip, std::time::Instant::now()) {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(HubError {
                error: "rate_limited".to_string(),
                message: message.to_string(),
            }),
        ));
    }

    let config = state.config.read().await;
    if let Some(existing_code) = state
        .player_to_room
        .get(&payload.player_uuid)
        .map(|entry| entry.value().clone())
        && existing_code != code
    {
        if state.rooms.contains_key(&existing_code) {
            return Err((
                StatusCode::CONFLICT,
                Json(HubError {
                    error: "already_in_room".to_string(),
                    message: "You are already in an active room.".to_string(),
                }),
            ));
        }
        tracing::warn!(
            "Auto-healing stale player_to_room entry for {} -> {}",
            payload.player_uuid,
            existing_code
        );
        state.player_to_room.remove(&payload.player_uuid);
    }
    if config.banned_uuids.contains(&payload.player_uuid) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(HubError {
                error: "banned".to_string(),
                message: "You are banned from Hub services.".to_string(),
            }),
        ));
    }
    drop(config);

    let room = match state.rooms.get(&code) {
        Some(r) => r,
        None => {
            state.record_join_miss(&client_ip, std::time::Instant::now());
            state
                .player_to_room
                .remove_if(&payload.player_uuid, |_, v| v == &code);
            return Err((
                StatusCode::NOT_FOUND,
                Json(HubError {
                    error: "code_not_found".to_string(),
                    message: format!("Room {} not found.", code),
                }),
            ));
        }
    };

    let pm = state.procmans.get(&room.server_id).ok_or((
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(HubError {
            error: "server_lost".to_string(),
            message: "The server hosting this room is currently disconnected.".to_string(),
        }),
    ))?;

    // Verify protocol hash
    let mut version_found = false;
    for entry in &pm.library {
        if entry.version == room.game_version {
            version_found = true;
            if entry.protocol_hash != payload.protocol_hash {
                tracing::warn!(
                    "Protocol mismatch for room {}: client hash {}, room hash {}",
                    code,
                    payload.protocol_hash,
                    entry.protocol_hash
                );
                return Err((
                    StatusCode::CONFLICT,
                    Json(HubError {
                        error: "protocol_mismatch".to_string(),
                        message: format!(
                            "Protocol mismatch for room {}. Your game version does not match the room's version ({}).",
                            code, room.game_version
                        ),
                    }),
                ));
            }
            break;
        }
    }

    if !version_found {
        tracing::error!(
            "Room {} uses version {}, but it's not in the hosting ProcMan's library",
            code,
            room.game_version
        );
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(HubError {
                error: "room_version_unavailable".to_string(),
                message: format!(
                    "The room requires game version {}, but the hosting server cannot currently verify its protocol. Please try again later.",
                    room.game_version
                ),
            }),
        ));
    }

    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 300; // 5 mins

    let ticket_data = ConnectionTicket {
        room_code: code.clone(),
        installation_id: *pm.key(),
        player_uuid: payload.player_uuid,
        exp,
    };

    let raw_ticket = encode_ticket(&ticket_data, &pm.ticket_hmac_secret).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(HubError {
                error: "ticket_error".to_string(),
                message: format!("Failed to encode connection ticket: {}", e),
            }),
        )
    })?;

    let ticket = B64.encode(raw_ticket);

    let addrs = pm
        .public_addrs
        .iter()
        .map(|ip| format_addr_with_port(ip, room.port))
        .collect();
    Ok(Json(JoinRoomResponse {
        code,
        addrs,
        server_hostname: pm.public_hostname.clone(),
        secret: room.secret.clone(),
        ticket,
        cert_hash: room.cert_hash.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ProcManSession, tests::test_config};
    use unhub_client::protocol::{LibraryEntry, RoomMetadata, RoomState, RoomSummary};
    use uuid::Uuid;

    #[tokio::test]
    async fn test_list_rooms_privacy_and_three_gate_debug_key() {
        let mk_room = |code: &str| RoomSummary {
            code: code.to_string(),
            port: 12000,
            game_version: "0.4.1".to_string(),
            secret: "sec".to_string(),
            state: RoomState::Lobby,
            player_count: 1,
            metadata: RoomMetadata {
                map: "".into(),
                difficulty: "".into(),
            },
            server_id: Uuid::new_v4(),
            cert_hash: None,
        };

        // Disabled state: default returns [], include_private returns 404.
        let state_off = HubState::with_debug_rooms(test_config(), false, None);
        state_off
            .rooms
            .insert("PRIV1".to_string(), mk_room("PRIV1"));
        let res_default = list_rooms(
            State(state_off.clone()),
            Query(ListRoomsQuery {
                include_private: false,
            }),
            HeaderMap::new(),
        )
        .await
        .expect("default GET /v1/rooms must return 200 []");
        assert!(res_default.0.is_empty());

        let err_off = list_rooms(
            State(state_off),
            Query(ListRoomsQuery {
                include_private: true,
            }),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(err_off.err(), Some(StatusCode::NOT_FOUND));

        // Enabled state: default still hides private rooms; missing/wrong key -> 403; valid key -> 200.
        let secret = "test-boot-secret-uuid".to_string();
        let state_on = HubState::with_debug_rooms(test_config(), true, Some(secret.clone()));
        state_on.rooms.insert("PRIV1".to_string(), mk_room("PRIV1"));
        state_on.rooms.insert("PUB01".to_string(), mk_room("PUB01"));
        state_on.room_is_public.insert("PUB01".to_string(), true);

        let default_on = list_rooms(
            State(state_on.clone()),
            Query(ListRoomsQuery {
                include_private: false,
            }),
            HeaderMap::new(),
        )
        .await
        .expect("default GET /v1/rooms must succeed");
        assert_eq!(
            default_on
                .0
                .iter()
                .map(|r| r.code.as_str())
                .collect::<Vec<_>>(),
            vec!["PUB01"]
        );

        let missing_key = list_rooms(
            State(state_on.clone()),
            Query(ListRoomsQuery {
                include_private: true,
            }),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(missing_key.err(), Some(StatusCode::FORBIDDEN));

        let mut wrong_hdrs = HeaderMap::new();
        wrong_hdrs.insert("X-Unhub-Debug-Key", "nope".parse().unwrap());
        let wrong_key = list_rooms(
            State(state_on.clone()),
            Query(ListRoomsQuery {
                include_private: true,
            }),
            wrong_hdrs,
        )
        .await;
        assert_eq!(wrong_key.err(), Some(StatusCode::FORBIDDEN));

        let mut valid_hdrs = HeaderMap::new();
        valid_hdrs.insert("X-Unhub-Debug-Key", secret.parse().unwrap());
        let all_rooms = list_rooms(
            State(state_on),
            Query(ListRoomsQuery {
                include_private: true,
            }),
            valid_hdrs,
        )
        .await
        .expect("valid debug key must return private + public rooms");
        assert_eq!(
            all_rooms
                .0
                .iter()
                .map(|r| r.code.as_str())
                .collect::<Vec<_>>(),
            vec!["PRIV1", "PUB01"]
        );
    }

    #[tokio::test]
    async fn test_stale_player_to_room_healed_on_join_and_same_room_rejoin() {
        let state = HubState::new(test_config());
        let pm_id = Uuid::new_v4();
        let player_id = Uuid::new_v4();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

        state.procmans.insert(
            pm_id,
            ProcManSession {
                tx,
                library: vec![LibraryEntry {
                    version: "0.4.1".to_string(),
                    protocol_hash: "hash1".to_string(),
                }],
                public_hostname: "127.0.0.1".to_string(),
                public_addrs: vec!["127.0.0.1".to_string()],
                last_heartbeat: std::time::Instant::now(),
                ticket_hmac_secret: "00112233445566778899aabbccddeeff".to_string(),
            },
        );
        state.rooms.insert(
            "REAL1".to_string(),
            RoomSummary {
                code: "REAL1".to_string(),
                port: 12000,
                game_version: "0.4.1".to_string(),
                secret: "sec-real".to_string(),
                state: RoomState::Lobby,
                player_count: 1,
                metadata: RoomMetadata {
                    map: "".into(),
                    difficulty: "".into(),
                },
                server_id: pm_id,
                cert_hash: None,
            },
        );

        // 1. Stale player_to_room pointing to a dead room must be auto-healed on join.
        let peer = OptionalConnectInfo(Some(std::net::SocketAddr::from(([127, 0, 0, 1], 40000))));
        state.player_to_room.insert(player_id, "DEAD0".to_string());
        let res = join_room(
            State(state.clone()),
            peer,
            HeaderMap::new(),
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: player_id,
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await;
        assert!(res.is_ok(), "stale player_to_room should auto-heal");
        assert!(!state.player_to_room.contains_key(&player_id));

        // 2. Same-room rejoin must issue a fresh ticket rather than 409 already_in_room.
        state.player_to_room.insert(player_id, "REAL1".to_string());
        let res2 = join_room(
            State(state.clone()),
            OptionalConnectInfo(Some(std::net::SocketAddr::from(([127, 0, 0, 1], 40000)))),
            HeaderMap::new(),
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: player_id,
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await;
        assert!(res2.is_ok(), "same-room rejoin should succeed");
    }

    #[tokio::test]
    async fn test_protocol_mismatch_does_not_echo_required_hash() {
        let state = HubState::new(test_config());
        let pm_id = Uuid::new_v4();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let secret_hash = "super-secret-room-protocol-hash-999";

        state.procmans.insert(
            pm_id,
            ProcManSession {
                tx,
                library: vec![LibraryEntry {
                    version: "0.4.1".to_string(),
                    protocol_hash: secret_hash.to_string(),
                }],
                public_hostname: "127.0.0.1".to_string(),
                public_addrs: vec!["127.0.0.1".to_string()],
                last_heartbeat: std::time::Instant::now(),
                ticket_hmac_secret: "00112233445566778899aabbccddeeff".to_string(),
            },
        );
        state.rooms.insert(
            "HASH1".to_string(),
            RoomSummary {
                code: "HASH1".to_string(),
                port: 12000,
                game_version: "0.4.1".to_string(),
                secret: "sec".to_string(),
                state: RoomState::Lobby,
                player_count: 1,
                metadata: RoomMetadata {
                    map: "".into(),
                    difficulty: "".into(),
                },
                server_id: pm_id,
                cert_hash: None,
            },
        );

        let err = join_room(
            State(state),
            OptionalConnectInfo(Some(std::net::SocketAddr::from(([127, 0, 0, 1], 40000)))),
            HeaderMap::new(),
            Path("HASH1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "wrong-hash".to_string(),
            }),
        )
        .await
        .expect_err("mismatched hash should fail with 409");

        assert_eq!(err.0, StatusCode::CONFLICT);
        assert_eq!(err.1.0.error, "protocol_mismatch");
        assert!(
            !err.1.0.message.contains(secret_hash),
            "409 message must not echo required protocol hash: {}",
            err.1.0.message
        );
    }

    #[tokio::test]
    async fn test_create_room_fails_immediately_on_create_room_failed() {
        let state = HubState::new(test_config());
        let pm_id = Uuid::new_v4();
        let player_id = Uuid::new_v4();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        state.procmans.insert(
            pm_id,
            ProcManSession {
                tx,
                library: vec![LibraryEntry {
                    version: "0.4.1".to_string(),
                    protocol_hash: "hash1".to_string(),
                }],
                public_hostname: "127.0.0.1".to_string(),
                public_addrs: vec!["127.0.0.1".to_string()],
                last_heartbeat: std::time::Instant::now(),
                ticket_hmac_secret: "00112233445566778899aabbccddeeff".to_string(),
            },
        );

        let nonce = "test-nonce".to_string();
        state.nonces.insert(
            nonce.clone(),
            crate::state::NonceEntry {
                player_uuid: player_id,
                client_ip: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                issued_at: std::time::Instant::now(),
            },
        );

        let state_clone = state.clone();
        tokio::spawn(async move {
            if let Some(ProcManMessage::CreateRoom { room_code, .. }) = rx.recv().await {
                let _ = crate::procman::handle_message(
                    &state_clone,
                    pm_id,
                    ProcManMessage::CreateRoomFailed {
                        room_code,
                        reason: "Spawn already in progress".to_string(),
                    },
                )
                .await;
            }
        });

        let started = std::time::Instant::now();
        let err = create_room(
            State(state.clone()),
            axum::extract::ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 40000))),
            HeaderMap::new(),
            Json(CreateRoomRequest {
                player_uuid: player_id,
                game_version: "0.4.1".to_string(),
                protocol_hash: "hash1".to_string(),
                nonce,
                solution: "0".to_string(),
            }),
        )
        .await
        .expect_err("create_room should fail when procman sends CreateRoomFailed");

        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "create_room waited too long ({:?}) instead of failing immediately",
            started.elapsed()
        );
        assert_eq!(err.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.1.0.error, "create_room_failed");
        assert!(state.rooms.is_empty());
        assert!(state.pending_creations.is_empty());
    }

    fn setup_join_test_state(trust_proxy_headers: bool) -> HubState {
        let mut cfg = test_config();
        cfg.trust_proxy_headers = trust_proxy_headers;
        let state = HubState::new(cfg);
        let pm_id = Uuid::new_v4();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

        state.procmans.insert(
            pm_id,
            ProcManSession {
                tx,
                library: vec![LibraryEntry {
                    version: "0.4.1".to_string(),
                    protocol_hash: "hash1".to_string(),
                }],
                public_hostname: "127.0.0.1".to_string(),
                public_addrs: vec!["127.0.0.1".to_string()],
                last_heartbeat: std::time::Instant::now(),
                ticket_hmac_secret: "00112233445566778899aabbccddeeff".to_string(),
            },
        );
        state.rooms.insert(
            "REAL1".to_string(),
            RoomSummary {
                code: "REAL1".to_string(),
                port: 12000,
                game_version: "0.4.1".to_string(),
                secret: "sec-real".to_string(),
                state: RoomState::Lobby,
                player_count: 1,
                metadata: RoomMetadata {
                    map: "".into(),
                    difficulty: "".into(),
                },
                server_id: pm_id,
                cert_hash: None,
            },
        );
        state
    }

    #[test]
    fn test_extract_client_ip_xff_rightmost_and_ignores_x_real_ip() {
        let loopback = Some(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        let public_peer = Some("198.51.100.99".parse().unwrap());

        // 1. Spoofed leftmost IP in X-Forwarded-For is ignored; rightmost proxy-appended IP wins.
        let mut hdrs = HeaderMap::new();
        hdrs.insert("X-Forwarded-For", "1.2.3.4, 198.51.100.42".parse().unwrap());
        assert_eq!(extract_client_ip(&hdrs, loopback, true), "198.51.100.42");

        // 2. Multi-hop XFF picks rightmost hop.
        let mut multi_hdrs = HeaderMap::new();
        multi_hdrs.insert(
            "X-Forwarded-For",
            "1.2.3.4, 10.0.0.2, 203.0.113.17".parse().unwrap(),
        );
        assert_eq!(
            extract_client_ip(&multi_hdrs, loopback, true),
            "203.0.113.17"
        );

        // 3. Client-spoofable X-Real-IP is ignored even when proxy headers are trusted.
        let mut real_hdrs = HeaderMap::new();
        real_hdrs.insert("X-Real-IP", " 203.0.113.5 ".parse().unwrap());
        real_hdrs.insert("X-Forwarded-For", "1.2.3.4, 198.51.100.42".parse().unwrap());
        assert_eq!(
            extract_client_ip(&real_hdrs, loopback, true),
            "198.51.100.42"
        );

        let mut real_only_hdrs = HeaderMap::new();
        real_only_hdrs.insert("X-Real-IP", "203.0.113.5".parse().unwrap());
        assert_eq!(
            extract_client_ip(&real_only_hdrs, loopback, true),
            "127.0.0.1"
        );

        // 4. Whitespace / trailing comma / empty / malformed XFF handled safely.
        let mut trailing_comma = HeaderMap::new();
        trailing_comma.insert("X-Forwarded-For", "  198.51.100.7 ,  ".parse().unwrap());
        assert_eq!(
            extract_client_ip(&trailing_comma, loopback, true),
            "198.51.100.7"
        );

        let mut empty_hdrs = HeaderMap::new();
        empty_hdrs.insert("X-Real-IP", "   ".parse().unwrap());
        empty_hdrs.insert("X-Forwarded-For", " , , ".parse().unwrap());
        assert_eq!(extract_client_ip(&empty_hdrs, loopback, true), "127.0.0.1");
        assert_eq!(extract_client_ip(&empty_hdrs, None, true), "unknown");

        // Malformed rightmost entry must not fall back to client-supplied leftmost entry.
        let mut bad_rightmost = HeaderMap::new();
        bad_rightmost.insert("X-Forwarded-For", "1.2.3.4, not-an-ip".parse().unwrap());
        assert_eq!(
            extract_client_ip(&bad_rightmost, loopback, true),
            "127.0.0.1"
        );
        assert_eq!(extract_client_ip(&bad_rightmost, None, true), "unknown");

        // 5. Proxy headers ignored when trust_proxy_headers=false or peer is non-loopback.
        assert_eq!(extract_client_ip(&hdrs, loopback, false), "127.0.0.1");
        assert_eq!(extract_client_ip(&hdrs, None, false), "unknown");
        assert_eq!(extract_client_ip(&hdrs, public_peer, true), "198.51.100.99");
    }

    #[tokio::test]
    async fn test_join_room_rate_limit_10_per_min() {
        let state = setup_join_test_state(true);
        let loopback = std::net::SocketAddr::from(([127, 0, 0, 1], 40000));

        // 10 requests from IP A (with varying spoofed leftmost XFF values) should all succeed.
        for i in 0..crate::state::JOIN_RATE_LIMIT_MAX_REQUESTS {
            let mut hdrs = HeaderMap::new();
            hdrs.insert(
                "X-Forwarded-For",
                format!("10.0.0.{i}, 198.51.100.10").parse().unwrap(),
            );
            let res = join_room(
                State(state.clone()),
                OptionalConnectInfo(Some(loopback)),
                hdrs,
                Path("REAL1".to_string()),
                Json(JoinRoomRequest {
                    player_uuid: Uuid::new_v4(),
                    protocol_hash: "hash1".to_string(),
                }),
            )
            .await;
            assert!(res.is_ok(), "request {i} within 10/min should succeed");
        }

        // 11th request from the same rightmost IP must return 429 even with a different spoofed leftmost IP.
        let mut hdrs_11 = HeaderMap::new();
        hdrs_11.insert("X-Forwarded-For", "9.9.9.9, 198.51.100.10".parse().unwrap());
        let err = join_room(
            State(state.clone()),
            OptionalConnectInfo(Some(loopback)),
            hdrs_11,
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await
        .expect_err("11th request within 1 minute must be rate limited");
        assert_eq!(err.0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(err.1.0.error, "rate_limited");

        // Separate IP B must remain unaffected.
        let mut hdrs_b = HeaderMap::new();
        hdrs_b.insert("X-Forwarded-For", "198.51.100.11".parse().unwrap());
        let res_b = join_room(
            State(state),
            OptionalConnectInfo(Some(loopback)),
            hdrs_b,
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await;
        assert!(res_b.is_ok(), "separate IP should not be rate limited");
    }

    #[tokio::test]
    async fn test_join_room_miss_cooldown() {
        let state = setup_join_test_state(true);
        let loopback = std::net::SocketAddr::from(([127, 0, 0, 1], 40000));

        // 1. Missing room from IP A returns 404 and arms short cooldown.
        let mut hdrs_a = HeaderMap::new();
        hdrs_a.insert("X-Forwarded-For", "1.1.1.1, 198.51.100.20".parse().unwrap());
        let miss_err = join_room(
            State(state.clone()),
            OptionalConnectInfo(Some(loopback)),
            hdrs_a,
            Path("NOPE1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await
        .expect_err("unknown room should return 404");
        assert_eq!(miss_err.0, StatusCode::NOT_FOUND);
        assert_eq!(miss_err.1.0.error, "code_not_found");

        // 2. Immediate follow-up from IP A (even with a different spoofed leftmost IP and valid room)
        // must return 429 during cooldown.
        let mut hdrs_a2 = HeaderMap::new();
        hdrs_a2.insert("X-Forwarded-For", "8.8.8.8, 198.51.100.20".parse().unwrap());
        let cooldown_err = join_room(
            State(state.clone()),
            OptionalConnectInfo(Some(loopback)),
            hdrs_a2,
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await
        .expect_err("follow-up during miss cooldown must return 429");
        assert_eq!(cooldown_err.0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(cooldown_err.1.0.error, "rate_limited");

        // 3. Separate IP B is unaffected by IP A's miss cooldown.
        let mut hdrs_b = HeaderMap::new();
        hdrs_b.insert("X-Forwarded-For", "198.51.100.21".parse().unwrap());
        let res_b = join_room(
            State(state.clone()),
            OptionalConnectInfo(Some(loopback)),
            hdrs_b,
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await;
        assert!(
            res_b.is_ok(),
            "separate IP must not be affected by cooldown"
        );

        // 4. Once cooldown expires, IP A can join normally again.
        state
            .join_rate_limits
            .get_mut("198.51.100.20")
            .expect("cooldown entry exists")
            .cooldown_until = Some(std::time::Instant::now() - std::time::Duration::from_millis(1));
        let mut hdrs_a3 = HeaderMap::new();
        hdrs_a3.insert("X-Forwarded-For", "198.51.100.20".parse().unwrap());
        let res_a3 = join_room(
            State(state),
            OptionalConnectInfo(Some(loopback)),
            hdrs_a3,
            Path("REAL1".to_string()),
            Json(JoinRoomRequest {
                player_uuid: Uuid::new_v4(),
                protocol_hash: "hash1".to_string(),
            }),
        )
        .await;
        assert!(res_a3.is_ok(), "IP A should succeed after cooldown expires");
    }
}
