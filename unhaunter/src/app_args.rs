use bevy::prelude::*;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum CliNetMode {
    #[default]
    Solo,
    PeerHost {
        port: u16,
        bind_addresses: Vec<String>,
    },
    Join {
        address: String,
        /// Base64 encoded connection ticket (postcard + HMAC-SHA256) issued by
        /// the Hub after PoW challenge. When present the Renet transport embeds
        /// it in the connection `user_data` so the dedicated server can validate
        /// the connection. `None` in singleplayer / direct-connect scenarios
        /// (no auth enforced).
        ticket: Option<String>,
    },
}

impl CliNetMode {
    pub fn is_authority(&self) -> bool {
        !matches!(self, CliNetMode::Join { .. })
    }
}

/// Binary-internal app arguments. Fields here are consumed at app-setup time
/// and never inserted into the ECS world.
pub struct AppArgs {
    /// Verbosity level for the log filter (0 = default, higher = more verbose).
    pub verbose: u8,
    /// When `true`, audio is silenced at startup.
    pub mute: bool,
    /// When `true`, applies the lowest in-memory graphics quality settings without persisting to disk.
    pub low_graphics: bool,
    /// Overrides the existing `FpsLimit` (default 60). `Some(0.0)` disables the cap.
    pub max_fps: Option<f32>,
    // --- fields forwarded into CliOptions ---
    pub include_draft_maps: bool,
    pub experimental_gear: bool,
    pub free_agency_gear: bool,
    pub net_mode: CliNetMode,
    pub installation_id_file: Option<String>,
    pub dedicated: bool,
    pub embedded: bool,
    pub procman_channel: Option<String>,
    pub hub_url: Option<String>,
    pub agent_port: Option<u16>,
    pub agent_audio_capture: bool,
    pub headless_client: bool,
    pub map_path: Option<String>,
    pub render_preview: Option<String>,
}

impl AppArgs {
    pub fn default_wasm() -> Self {
        Self {
            verbose: 0,
            mute: false,
            low_graphics: false,
            max_fps: None,
            include_draft_maps: false,
            experimental_gear: false,
            free_agency_gear: false,
            net_mode: CliNetMode::Solo,
            installation_id_file: None,
            dedicated: false,
            embedded: false,
            procman_channel: None,
            hub_url: None,
            agent_port: None,
            agent_audio_capture: false,
            headless_client: false,
            map_path: None,
            render_preview: None,
        }
    }
}
