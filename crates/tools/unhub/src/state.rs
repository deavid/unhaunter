use dashmap::DashMap;
use moka::sync::Cache;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use unhub_client::protocol::{LibraryEntry, RoomSummary};
use uuid::Uuid;

pub(crate) const JOIN_RATE_LIMIT_MAX_REQUESTS: usize = 10;
pub(crate) const JOIN_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
pub(crate) const JOIN_MISS_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct JoinRateLimitEntry {
    pub timestamps: VecDeque<Instant>,
    pub cooldown_until: Option<Instant>,
}

pub(crate) struct PendingRoomCreation {
    pub server_id: Uuid,
    pub tx: tokio::sync::oneshot::Sender<Result<RoomSummary, String>>,
}

#[derive(Clone)]
pub(crate) struct HubState {
    pub rooms: Arc<DashMap<String, RoomSummary>>,
    pub pending_creations: Arc<DashMap<String, PendingRoomCreation>>,
    /// Per-room visibility flag (`is_public: bool`, default `false` / private).
    /// Hook for future public matchmaking rooms; `GET /v1/rooms` hides private rooms by default.
    pub room_is_public: Arc<DashMap<String, bool>>,
    /// Gate (a): opt-in env var (`UNHUB_EXPOSE_ROOMS=1`) checked at startup (off by default).
    pub debug_rooms_enabled: bool,
    /// Gate (b): fresh random secret generated on boot when `debug_rooms_enabled` is true.
    pub debug_rooms_key: Option<String>,
    pub procmans: Arc<DashMap<Uuid, ProcManSession>>,
    pub config: Arc<tokio::sync::RwLock<HubConfig>>,
    pub start_time: std::time::Instant,
    pub rooms_by_ip: Arc<DashMap<std::net::IpAddr, Vec<String>>>,
    pub room_to_ip: Arc<DashMap<String, std::net::IpAddr>>,
    pub player_to_room: Arc<DashMap<Uuid, String>>,
    pub nonces: Arc<DashMap<String, NonceEntry>>,
    pub join_rate_limits: Arc<DashMap<String, JoinRateLimitEntry>>,
    pub active_players: Cache<Uuid, ()>,
    pub active_sessions: Cache<Uuid, u16>,
    /// Rolling 1-hour window: installation_id → version string (never written to disk).
    pub players_1h: Cache<Uuid, String>,
    /// Rolling 24-hour window: installation_id → version string (never written to disk).
    pub players_24h: Cache<Uuid, String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct HubConfig {
    pub version: u32,
    #[serde(default = "default_api_bind")]
    pub api_bind: String,
    #[serde(default = "default_procman_bind")]
    pub procman_bind: String,
    pub official_server_keys: std::collections::HashMap<Uuid, String>,
    pub banned_uuids: HashSet<Uuid>,
    pub allowed_procman_uuids: HashSet<Uuid>,
    pub max_rooms_per_ip: usize,
    pub trust_proxy_headers: bool,
    pub pow_difficulty: u32,
    /// Path to the append-only hourly stats log file.
    /// If absent, stats logging is disabled.
    #[serde(default)]
    pub stats_log_path: Option<String>,
}

fn default_api_bind() -> String {
    "127.0.0.1:3000".to_string()
}

fn default_procman_bind() -> String {
    "127.0.0.1:11000".to_string()
}

pub(crate) struct NonceEntry {
    pub player_uuid: Uuid,
    pub client_ip: std::net::IpAddr,
    pub issued_at: std::time::Instant,
}

pub(crate) struct ProcManSession {
    pub tx: tokio::sync::mpsc::UnboundedSender<unhub_client::protocol::ProcManMessage>,
    pub library: Vec<LibraryEntry>,
    /// Original hostname (or IP) from the ProcMan config's `public_addr` field.
    pub public_hostname: String,
    /// Resolved IP addresses (no port) from the ProcMan's `public_addr`
    /// hostname. IPv4 entries come before IPv6. Never contains hostnames.
    pub public_addrs: Vec<String>,
    pub last_heartbeat: std::time::Instant,
    /// HMAC-SHA256 key used to sign JWT connection tickets for this procman's
    /// dedicated servers. Sent during handshake and stored for ticket issuance.
    pub ticket_hmac_secret: String,
}

impl HubState {
    pub(crate) fn new(config: HubConfig) -> Self {
        let debug_rooms_enabled = std::env::var("UNHUB_EXPOSE_ROOMS").as_deref() == Ok("1");
        let debug_rooms_key = debug_rooms_enabled.then(|| Uuid::new_v4().to_string());
        Self::with_debug_rooms(config, debug_rooms_enabled, debug_rooms_key)
    }

    pub(crate) fn with_debug_rooms(
        config: HubConfig,
        debug_rooms_enabled: bool,
        debug_rooms_key: Option<String>,
    ) -> Self {
        Self {
            rooms: Arc::new(DashMap::new()),
            pending_creations: Arc::new(DashMap::new()),
            room_is_public: Arc::new(DashMap::new()),
            debug_rooms_enabled,
            debug_rooms_key,
            procmans: Arc::new(DashMap::new()),
            config: Arc::new(tokio::sync::RwLock::new(config)),
            start_time: std::time::Instant::now(),
            rooms_by_ip: Arc::new(DashMap::new()),
            room_to_ip: Arc::new(DashMap::new()),
            player_to_room: Arc::new(DashMap::new()),
            nonces: Arc::new(DashMap::new()),
            join_rate_limits: Arc::new(DashMap::new()),
            active_players: Cache::builder()
                .max_capacity(100_000)
                .time_to_live(Duration::from_secs(7200))
                .build(),
            active_sessions: Cache::builder()
                .max_capacity(100_000)
                .time_to_live(Duration::from_secs(600))
                .build(),
            players_1h: Cache::builder()
                .max_capacity(100_000)
                .time_to_live(Duration::from_secs(3600))
                .build(),
            players_24h: Cache::builder()
                .max_capacity(100_000)
                .time_to_live(Duration::from_secs(86400))
                .build(),
        }
    }

    pub(crate) fn remove_room(&self, code: &str) {
        self.rooms.remove(code);
        self.room_is_public.remove(code);
        if let Some((_, ip)) = self.room_to_ip.remove(code)
            && let Some(mut rooms) = self.rooms_by_ip.get_mut(&ip)
        {
            rooms.retain(|c| c != code);
            if rooms.is_empty() {
                drop(rooms);
                self.rooms_by_ip.remove(&ip);
            }
        }
        self.player_to_room.retain(|_, room_code| room_code != code);
    }

    pub(crate) fn check_join_rate_limit(
        &self,
        client_key: &str,
        now: Instant,
    ) -> Result<(), &'static str> {
        {
            let mut entry = self
                .join_rate_limits
                .entry(client_key.to_string())
                .or_default();

            if let Some(until) = entry.cooldown_until {
                if now < until {
                    return Err(
                        "Too many failed join attempts. Please wait a moment and try again.",
                    );
                }
                entry.cooldown_until = None;
            }

            while let Some(&front) = entry.timestamps.front() {
                if now.saturating_duration_since(front) >= JOIN_RATE_LIMIT_WINDOW {
                    entry.timestamps.pop_front();
                } else {
                    break;
                }
            }

            if entry.timestamps.len() >= JOIN_RATE_LIMIT_MAX_REQUESTS {
                return Err("Too many join requests. Please wait a minute and try again.");
            }

            entry.timestamps.push_back(now);
        }

        if self.join_rate_limits.len() > 10_000 {
            self.join_rate_limits.retain(|_, v| {
                v.cooldown_until.is_some_and(|until| now < until)
                    || v.timestamps
                        .back()
                        .is_some_and(|&t| now.saturating_duration_since(t) < JOIN_RATE_LIMIT_WINDOW)
            });
        }

        Ok(())
    }

    pub(crate) fn record_join_miss(&self, client_key: &str, now: Instant) {
        let mut entry = self
            .join_rate_limits
            .entry(client_key.to_string())
            .or_default();
        entry.cooldown_until = Some(now + JOIN_MISS_COOLDOWN);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use unhub_client::protocol::{RoomMetadata, RoomState};

    pub(crate) fn test_config() -> HubConfig {
        HubConfig {
            version: 1,
            api_bind: "127.0.0.1:0".to_string(),
            procman_bind: "127.0.0.1:0".to_string(),
            official_server_keys: Default::default(),
            banned_uuids: Default::default(),
            allowed_procman_uuids: Default::default(),
            max_rooms_per_ip: 5,
            trust_proxy_headers: false,
            pow_difficulty: 0,
            stats_log_path: None,
        }
    }

    #[test]
    fn test_remove_room_purges_player_to_room() {
        let state = HubState::new(test_config());
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let server_id = Uuid::new_v4();
        let player_a = Uuid::new_v4();
        let player_b = Uuid::new_v4();

        state.rooms.insert(
            "ROOMA".to_string(),
            RoomSummary {
                code: "ROOMA".to_string(),
                port: 12000,
                game_version: "0.4.1".to_string(),
                secret: "sec-a".to_string(),
                state: RoomState::Lobby,
                player_count: 1,
                metadata: RoomMetadata {
                    map: "".into(),
                    difficulty: "".into(),
                },
                server_id,
                cert_hash: None,
            },
        );
        state.rooms.insert(
            "ROOMB".to_string(),
            RoomSummary {
                code: "ROOMB".to_string(),
                port: 12001,
                game_version: "0.4.1".to_string(),
                secret: "sec-b".to_string(),
                state: RoomState::Lobby,
                player_count: 1,
                metadata: RoomMetadata {
                    map: "".into(),
                    difficulty: "".into(),
                },
                server_id,
                cert_hash: None,
            },
        );
        state.room_to_ip.insert("ROOMA".to_string(), ip);
        state.room_to_ip.insert("ROOMB".to_string(), ip);
        state
            .rooms_by_ip
            .insert(ip, vec!["ROOMA".to_string(), "ROOMB".to_string()]);
        state.player_to_room.insert(player_a, "ROOMA".to_string());
        state.player_to_room.insert(player_b, "ROOMB".to_string());

        state.remove_room("ROOMA");

        assert!(!state.rooms.contains_key("ROOMA"));
        assert!(!state.room_to_ip.contains_key("ROOMA"));
        assert!(!state.player_to_room.contains_key(&player_a));
        assert_eq!(
            state.rooms_by_ip.get(&ip).map(|r| r.clone()),
            Some(vec!["ROOMB".to_string()])
        );
        assert_eq!(
            state.player_to_room.get(&player_b).map(|r| r.clone()),
            Some("ROOMB".to_string())
        );

        state.remove_room("ROOMB");
        assert!(!state.rooms_by_ip.contains_key(&ip));
        assert!(!state.player_to_room.contains_key(&player_b));
    }
}
