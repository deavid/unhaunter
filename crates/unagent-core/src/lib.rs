use serde::{Deserialize, Serialize};

/// Snapshot of everything a fair human player at this client can perceive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerPerception {
    pub timestamp_secs: f64,
    pub ui_context: String,
    pub in_game_ui: Option<String>,
    pub simulation_state: String,
    pub boot_state: String,
    pub paused: bool,
    pub ui_buttons: Vec<UiButtonInfo>,
    pub player: Option<LocalPlayerPerception>,
    pub visible_entities: Vec<VisibleEntityInfo>,
    pub recent_audio: Vec<HeardAudioEvent>,
    pub walkie_active: Option<String>,
    #[serde(default)]
    pub summary: Option<SummaryPerception>,
}

/// Fair summary screen readout parsed from visible `Text` nodes in `UIContextState::Summary`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SummaryPerception {
    pub mission_successful: Option<bool>,
    pub ghosts_unhaunted: Option<String>,
    pub grade: Option<String>,
    pub ghost_list: Option<String>,
    pub final_score: Option<String>,
    pub raw_lines: Vec<String>,
}

/// Interactive button visible in the current UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiButtonInfo {
    pub index: usize,
    pub entity_bits: u64,
    pub label: String,
    pub kind: String,
    pub disabled: bool,
    pub selected: bool,
}

/// Fair perception of the local player's own body, vitals, room, and gear.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPlayerPerception {
    pub position: [f32; 3],
    pub board_pos: [i32; 3],
    pub direction: [f32; 3],
    pub room: Option<String>,
    pub in_truck: bool,
    pub hiding: bool,
    pub spectating: bool,
    pub vitals: Option<VitalsPerception>,
    pub left_hand: Option<GearPerception>,
    pub right_hand: Option<GearPerception>,
    #[serde(default)]
    pub active_belt_slot: Option<u8>,
    pub inventory: Vec<GearPerception>,
    pub belt: [Option<GearPerception>; 4],
    pub backpack: Vec<Option<GearPerception>>,
    pub overflow: Option<GearPerception>,
    pub backpack_open: bool,
    pub active_channel: Option<String>,
    pub waypoint_count: usize,
}

/// Local player vitals and stamina.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VitalsPerception {
    pub health: f32,
    pub sanity: f32,
    pub asphyxia_immediate: f32,
    pub asphyxia_acute: f32,
    pub asphyxia_chronic: f32,
    pub stamina: f32,
    pub stamina_max: f32,
    pub exhausted: bool,
}

/// Fair perception of an item in the local player's hands or inventory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GearPerception {
    pub kind: String,
    pub name: String,
    pub is_on: Option<bool>,
    pub battery: Option<f32>,
    pub status_text: Option<String>,
    pub glitching: bool,
}

/// Entity inside the local player's line-of-sight visibility field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisibleEntityInfo {
    pub entity_bits: u64,
    pub kind: String,
    pub label: String,
    pub position: [f32; 3],
    pub board_pos: [i32; 3],
    pub distance: f32,
    pub is_on: Option<bool>,
    pub is_open: Option<bool>,
    pub visibility: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectral_glow: Option<String>,
}

/// Recent audio event, walkie line, or on-screen hint received by this client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeardAudioEvent {
    pub timestamp_secs: f64,
    pub source: String,
    pub detail: String,
    pub volume: Option<f32>,
}

/// Low-level action driving real UI, input, navigation, or interaction paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PlayerAction {
    ClickButton {
        entity_bits: Option<u64>,
        label: Option<String>,
        hold_secs: Option<f32>,
    },
    PressKey {
        key: String,
    },
    MoveTo {
        x: f32,
        y: f32,
        z: Option<f32>,
        run: Option<bool>,
    },
    MoveDirection {
        dx: f32,
        dy: f32,
        run: Option<bool>,
        duration_secs: f32,
    },
    AimAt {
        dx: f32,
        dy: f32,
    },
    Interact {
        entity_bits: Option<u64>,
    },
    UseLeftHand,
    UseRightHand,
    CycleInventory {
        prev: Option<bool>,
    },
    SwapHands,
    TapBeltSlot {
        slot: u8,
    },
    HoldDropBeltSlot {
        slot: u8,
        hold_secs: f32,
    },
    ToggleBackpack,
    SwapBackpackBelt {
        bag_slot: u8,
        belt_slot: u8,
    },
    TuckOverflowToBackpack {
        bag_slot: u8,
    },
    CancelBackpack,
    Grab,
    Drop,
    Hide,
    Unhide,
    Stop,
}

/// Result of submitting a `PlayerAction`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResponse {
    pub ok: bool,
    pub detail: String,
}

/// Clock control request for pausing, resuming, scaling, or advancing simulation time.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum TimeControlRequest {
    Pause,
    Resume,
    SetSpeed {
        speed: f32,
    },
    Advance {
        seconds: f32,
        wake_on: Option<Vec<String>>,
    },
}

/// Result of a `TimeControlRequest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeControlResponse {
    pub ok: bool,
    pub paused: bool,
    pub elapsed_secs: f64,
    pub woke_reason: String,
}

/// Request to save a screenshot of the primary window as a PNG.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotRequest {
    pub path: String,
}

/// Result of a `ScreenshotRequest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotResponse {
    pub path: String,
    pub width: u32,
    pub height: u32,
}

/// Request to export the most recent captured audio window to OGG (and optional spectrogram/WAV).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSnapRequest {
    pub seconds: f32,
    pub ogg_path: String,
    pub spectrogram_path: Option<String>,
    pub wav_path: Option<String>,
}

/// Result and signal statistics from an `AudioSnapRequest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSnapResponse {
    pub ogg_path: String,
    pub spectrogram_path: Option<String>,
    pub wav_path: Option<String>,
    pub duration_secs: f32,
    pub sample_rate: u32,
    pub channels: u16,
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub non_silent: bool,
}

fn default_win_mission_max_secs() -> f32 {
    300.0
}

/// High-level autonomous investigation goal executed locally by `unagent-plugin` at 60Hz.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "goal", rename_all = "snake_case")]
pub enum AutopilotGoal {
    #[default]
    Idle,
    ExploreHouse {
        target_rooms: Option<usize>,
        max_duration_secs: Option<f32>,
        return_to_truck: bool,
    },
    ReturnToTruck,
    InvestigateRoom {
        room_name: String,
        dwell_secs: f32,
    },
    FollowTeammate,
    WinMission {
        #[serde(default = "default_win_mission_max_secs")]
        max_duration_secs: f32,
    },
}

/// Per-room evidence and telemetry summary accumulated by the investigator autopilot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMemorySummary {
    pub name: String,
    pub visits: u32,
    pub dwell_secs: f32,
    pub min_temp_c: Option<f32>,
    pub max_temp_c: Option<f32>,
    pub max_emf: Option<f32>,
    pub glitch_seen: bool,
    pub anchor_pos: [f32; 3],
}

/// Summary of the investigator's fair local knowledge accumulated during the mission.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InvestigatorMemorySummary {
    pub visited_rooms: Vec<RoomMemorySummary>,
    pub known_doors_count: usize,
    pub known_switches_count: usize,
    pub known_hiding_spots_count: usize,
    pub known_van_entry: Option<[f32; 3]>,
    pub explored_tiles_count: usize,
    pub confirmed_evidence: Vec<String>,
    pub recent_danger_events: Vec<String>,
    #[serde(default)]
    pub deduced_ghost: Option<String>,
    #[serde(default)]
    pub confirmed_evidences: Vec<String>,
    #[serde(default)]
    pub repellent_crafted: bool,
    #[serde(default)]
    pub ghost_expelled: bool,
    #[serde(default)]
    pub possible_ghosts_count: usize,
}

/// Live status snapshot of the 60Hz autonomous investigator autopilot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutopilotStatus {
    pub goal: AutopilotGoal,
    pub phase: String,
    pub reflex_active: Option<String>,
    pub elapsed_secs: f32,
    pub completed: bool,
    pub last_note: String,
    pub memory: InvestigatorMemorySummary,
}

/// High-level category for mission flight-recorder timeline entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineCategory {
    Walkie,
    Ui,
    Gear,
    Navigation,
    World,
    Sensor,
    Survival,
    Sfx,
    Autopilot,
}

/// Discrete milestone or coalesced event captured by `MissionTimeline`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TimelineEvent {
    WalkieStarted {
        event: String,
        subtitle: String,
        ogg_path: String,
    },
    WalkieEnded {
        event: String,
        subtitle: String,
        duration_secs: f32,
    },
    WalkieInterrupted {
        event: String,
        subtitle: String,
        reason: String,
    },
    UiClick {
        label: String,
        kind: String,
    },
    InventoryChanged {
        left_hand: Option<String>,
        right_hand: Option<String>,
        inventory: Vec<String>,
    },
    GearToggled {
        slot: String,
        gear: String,
        is_on: bool,
    },
    TruckEntered,
    TruckExited,
    JournalChanged {
        ghost_type: Option<String>,
        evidences_found: Vec<String>,
        evidences_missing: Vec<String>,
        ghosts_discarded_count: usize,
    },
    RepellentCrafted {
        crafted_count: u32,
        max_crafts: u32,
    },
    RoomChanged {
        from: Option<String>,
        to: Option<String>,
        prev_dwell_secs: f32,
    },
    WorldInteraction {
        entity_bits: u64,
        kind: String,
        label: String,
        state: String,
    },
    HidingEntered,
    HidingExited,
    TemperatureThreshold {
        room: Option<String>,
        threshold_c: f32,
        temp_c: f32,
    },
    RoomEmfPeak {
        room: Option<String>,
        emf_level: f32,
    },
    ElectronicGlitchChanged {
        active: bool,
        gear: String,
    },
    HuntWarning {
        detail: String,
    },
    HealthDamaged {
        delta: f32,
        health_after: f32,
    },
    SanityMilestone {
        threshold_pct: f32,
        sanity: f32,
    },
    AsphyxiaChanged {
        active: bool,
        acute: f32,
    },
    SfxBurst {
        source: String,
        sound_file: String,
        count: u32,
        first_mission_secs: f32,
        last_mission_secs: f32,
        max_volume: f32,
    },
    AutopilotPhaseChanged {
        phase: String,
        note: String,
    },
}

/// Single timestamped entry in the mission flight-recorder timeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub seq: u64,
    pub app_secs: f64,
    pub mission_secs: f32,
    pub category: TimelineCategory,
    pub event: TimelineEvent,
}

/// Wire response for `GET /timeline`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineResponse {
    pub next_seq: u64,
    pub total_entries: usize,
    pub mission_secs: f32,
    pub entries: Vec<TimelineEntry>,
}
