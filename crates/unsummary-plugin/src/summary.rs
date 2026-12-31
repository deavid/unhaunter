use crate::assets::SummaryAssets;
use crate::components::{
    SCamera, SummaryBlueprintImage, SummaryBlueprintPinsContainer, SummaryContinueButton,
    SummaryContinueLabel, SummaryContinueProgressBar, SummaryEvidenceChip, SummaryFloorButton,
    SummaryGradeBadge, SummaryHeaderVerdictBadge, SummaryLedgerRow, SummaryLedgerValue,
    SummaryPinPulse, SummaryReplayButton, SummaryReplayLabel, SummaryUI, SummaryUIType,
    SummaryXpFillBar,
};
use crate::forensic::{SummaryBlueprintTextures, SummaryFloorState};
use bevy::{
    camera::{ClearColorConfig, visibility::RenderLayers},
    input::{
        ButtonState,
        mouse::{MouseButtonInput, MouseMotion, MouseWheel},
    },
    prelude::*,
    ui::IsDefaultUiCamera,
};
use bevy_replicon::prelude::Remote;
use unaudiospatial_core::components::FlatAudio;
use unboard_core::entity::{GameSprite, MapTileSprite};
use unboard_core::resources::board_topology::BoardTopology;
use uncareer_core::grade::Grade;
use unclassic_mode_core::components::GCameraArena;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_app_core::utils::time::format_time;
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungearitems_core::events::RepellentUsedEvent;
use unghost_core::components::logic::ghost_death::GhostDeathSignal;
use unghost_core::components::logic::ghost_sprite::GhostSprite;
use unghost_core::tags::GhostTag;
use uninvestigation_core::ghost::GhostType;
use unmission_core::summary::{
    ActiveMissionEvaluator, ForensicEvidenceStatus, ForensicFloorInfo, ForensicPinKind,
    SummaryData, SummaryLineCategory,
};
use unplayer_core::components::PlayerSprite;
use unrender_std::custom_material1::CustomMaterial1;
use unreplicon_core::components::{LobbyInfo, ServerGamePhase};
use unreplicon_core::resources::{LocalPlayer, SessionOrigin};
use untmxmap_core::resources::maps::Maps;
use unvitals_core::components::PlayerVitals;
use unvitals_core::events::PlayerDiedEvent;

// ---------------------------------------------------------------------------
// Palette (Truck Monitor / After-Action Case File aesthetic)
// ---------------------------------------------------------------------------
const COLOR_BACKDROP: Color = Color::srgba(0.05, 0.06, 0.09, 1.0);
const COLOR_CLEAR_BG: Color = Color::srgb(0.04, 0.05, 0.07);
const COLOR_CARD_BG: Color = Color::srgba(0.075, 0.098, 0.135, 1.0);
const COLOR_CARD_SUB: Color = Color::srgba(0.055, 0.075, 0.105, 1.0);
const COLOR_BORDER: Color = Color::srgba(0.16, 0.25, 0.33, 1.0);
const COLOR_BORDER_ACCENT: Color = Color::srgba(0.24, 0.56, 0.69, 1.0);
const COLOR_TEXT_PRIMARY: Color = Color::srgb(0.92, 0.95, 0.98);
const COLOR_TEXT_MUTED: Color = Color::srgb(0.60, 0.69, 0.77);
const COLOR_ACCENT_TEAL: Color = Color::srgb(0.32, 0.82, 0.90);
const COLOR_EMERALD: Color = Color::srgb(0.24, 0.84, 0.54);
const COLOR_AMBER: Color = Color::srgb(0.96, 0.72, 0.26);
const COLOR_CRIMSON: Color = Color::srgb(0.95, 0.34, 0.36);
const COLOR_BTN_PRIMARY: Color = Color::srgba(0.14, 0.38, 0.48, 1.0);
const COLOR_BTN_PRIMARY_HOVER: Color = Color::srgba(0.20, 0.50, 0.62, 1.0);
const COLOR_BTN_SECONDARY: Color = Color::srgba(0.12, 0.17, 0.23, 1.0);
const COLOR_BTN_SECONDARY_HOVER: Color = Color::srgba(0.18, 0.26, 0.35, 1.0);
const COLOR_PILL_ACTIVE: Color = Color::srgba(0.20, 0.48, 0.60, 1.0);
const COLOR_PILL_INACTIVE: Color = Color::srgba(0.10, 0.15, 0.20, 1.0);

pub(crate) const SUMMARY_CAMERA_LAYER: usize = 31;
pub(crate) const SUMMARY_AFK_SECS: f32 = 60.0;

pub(crate) const REVEAL_TOTAL_SECS: f32 = 2.4;
pub(crate) const REVEAL_SKIP_THRESHOLD: f32 = 2.16;
const REVEAL_HEADER_END: f32 = 0.25;
const REVEAL_CHIP_START: f32 = 0.25;
const REVEAL_CHIP_STAGGER: f32 = 0.11;
const REVEAL_LEDGER_START: f32 = 0.45;
const REVEAL_LEDGER_STAGGER: f32 = 0.16;
const REVEAL_LEDGER_ROLL: f32 = 0.30;
const REVEAL_TOTALS_START: f32 = 1.20;
const REVEAL_TOTALS_END: f32 = 1.85;
const REVEAL_XP_START: f32 = 1.35;
const REVEAL_XP_END: f32 = 1.95;
const REVEAL_GRADE_START: f32 = 1.75;
const REVEAL_GRADE_END: f32 = 2.15;

const SFX_HEADER_STAMP: &str = "sounds/switch-on-1.ogg";
const SFX_CHIP_POP: &str = "sounds/effects-chirp-shorter.ogg";
const SFX_CLICK: &str = "sounds/effects-chirp-click.ogg";
const SFX_PROFIT: &str = "sounds/effects-dingdingding.ogg";
const SFX_LOSS: &str = "sounds/invalid-action-buzz.ogg";

#[derive(Resource)]
pub(crate) struct SummaryAfkTimer(pub Timer);

#[derive(Resource, Debug, Clone)]
pub(crate) struct SummaryRevealState {
    pub elapsed: f32,
    pub header_sfx_played: bool,
    pub chips_sfx_count: usize,
    pub ledger_sfx_count: usize,
    pub totals_sfx_played: bool,
    pub grade_sfx_played: bool,
    pub skipped: bool,
}

impl Default for SummaryRevealState {
    fn default() -> Self {
        Self {
            elapsed: 0.0,
            header_sfx_played: false,
            chips_sfx_count: 0,
            ledger_sfx_count: 0,
            totals_sfx_played: false,
            grade_sfx_played: false,
            skipped: false,
        }
    }
}

impl SummaryRevealState {
    pub(crate) fn is_complete(&self) -> bool {
        self.elapsed >= REVEAL_SKIP_THRESHOLD
    }

    pub(crate) fn skip(&mut self) {
        self.elapsed = REVEAL_TOTAL_SECS;
        self.header_sfx_played = true;
        self.chips_sfx_count = usize::MAX;
        self.ledger_sfx_count = usize::MAX;
        self.totals_sfx_played = true;
        self.grade_sfx_played = true;
        self.skipped = true;
    }
}

// ---------------------------------------------------------------------------
// 3-Layer Map-Bleed Fix: Safety Sweep & Isolated Camera
// ---------------------------------------------------------------------------

/// Safety sweep on `OnEnter(UIContextState::Summary)`:
/// 1. Despawns any surviving non-`Remote` `GameSprite` / `MapTileSprite`.
/// 2. Hides and strips visual components (`Sprite`, `Mesh2d`, `MeshMaterial2d<CustomMaterial1>`,
///    `MeshMaterial2d<ColorMaterial>`) on **every** `GameSprite` / `MapTileSprite` including
///    `With<Remote>` entities.
/// 3. Deactivates (and despawns non-`Remote`) lingering arena/world cameras so no Layer-0 world
///    camera can render behind `SummaryUI`.
pub(crate) fn sweep_lingering_world_visuals(
    mut commands: Commands,
    q_local_world: Query<Entity, (Or<(With<GameSprite>, With<MapTileSprite>)>, Without<Remote>)>,
    q_remote_world: Query<Entity, (Or<(With<GameSprite>, With<MapTileSprite>)>, With<Remote>)>,
    mut q_other_cameras: Query<
        (Entity, &mut Camera, Has<GCameraArena>, Has<Remote>),
        Without<SCamera>,
    >,
) {
    for entity in q_local_world.iter() {
        commands.entity(entity).despawn();
    }
    for entity in q_remote_world.iter() {
        commands
            .entity(entity)
            .insert(Visibility::Hidden)
            .remove::<(
                Sprite,
                Mesh2d,
                MeshMaterial2d<CustomMaterial1>,
                MeshMaterial2d<ColorMaterial>,
            )>();
    }
    for (cam_entity, mut cam, is_arena, is_remote) in &mut q_other_cameras {
        cam.is_active = false;
        if is_arena && !is_remote {
            commands.entity(cam_entity).despawn();
        }
    }
    debug!("Summary safety sweep completed: world visuals stripped and arena cameras silenced.");
}

pub(crate) fn setup(mut commands: Commands, q_existing: Query<Entity, With<SCamera>>) {
    for cam in q_existing.iter() {
        commands.entity(cam).despawn();
    }
    commands.spawn((
        Camera2d,
        Camera {
            order: 0,
            clear_color: ClearColorConfig::Custom(COLOR_CLEAR_BG),
            ..default()
        },
        IsDefaultUiCamera,
        RenderLayers::layer(SUMMARY_CAMERA_LAYER),
        SCamera,
    ));
    debug!(
        "Summary camera setup on isolated RenderLayers::layer({})",
        SUMMARY_CAMERA_LAYER
    );
}

pub(crate) fn cleanup(
    mut commands: Commands,
    qc: Query<Entity, With<SCamera>>,
    qu: Query<Entity, With<SummaryUI>>,
) {
    for cam in qc.iter() {
        commands.entity(cam).despawn();
    }
    for ui_entity in qu.iter() {
        commands.entity(ui_entity).despawn();
    }
}

// ---------------------------------------------------------------------------
// Passive Mission Tracking (InGame)
// ---------------------------------------------------------------------------

pub(crate) fn reset_summary_for_mission(
    mut sd: ResMut<SummaryData>,
    difficulty: Res<CurrentDifficulty>,
    board_topology: Option<Res<BoardTopology>>,
) {
    *sd = SummaryData::new(vec![], *difficulty);
    if let Some(board_topology) = board_topology {
        sd.map_path = board_topology.map_path.clone();
        sd.mission_reward_base = board_topology.mission_reward_base;
        sd.required_deposit = board_topology.required_deposit;
    }
}

pub(crate) fn track_spawned_ghosts(
    q: Query<&GhostSprite, (Added<GhostSprite>, With<GhostTag>)>,
    mut sd: ResMut<SummaryData>,
) {
    for sprite in q.iter() {
        sd.ghost_types.push(sprite.class);
    }
}

pub(crate) fn track_dead_ghosts(
    q: Query<(), (Added<GhostDeathSignal>, With<GhostTag>)>,
    mut sd: ResMut<SummaryData>,
) {
    for _ in q.iter() {
        sd.ghosts_unhaunted += 1;
    }
}

pub(crate) fn track_repellent_use(
    mut ev: MessageReader<RepellentUsedEvent>,
    mut sd: ResMut<SummaryData>,
) {
    for _ in ev.read() {
        sd.repellent_used_amt += 1;
    }
}

pub(crate) fn update_time(
    time: Res<Time>,
    mut sd: ResMut<SummaryData>,
    qp: Query<(&PlayerSprite, &PlayerVitals)>,
    difficulty: Res<CurrentDifficulty>,
    board_topology: Option<Res<BoardTopology>>,
    q_phase: Query<&unreplicon_core::components::ServerGamePhase>,
) {
    if q_phase
        .iter()
        .any(|p| *p == unreplicon_core::components::ServerGamePhase::Concluding)
    {
        return;
    }

    sd.difficulty = *difficulty;
    if let Some(board_topology) = board_topology {
        sd.map_path = board_topology.map_path.clone();
        sd.mission_reward_base = board_topology.mission_reward_base;
        sd.required_deposit = board_topology.required_deposit;
    }
    sd.time_taken_secs += time.delta_secs();
    let total_sanity: f32 = qp.iter().map(|(_, v)| v.sanity).sum();
    let player_count = qp.iter().count();
    let alive_count = qp.iter().filter(|(_, v)| v.health > 0.0).count();

    sd.player_count = player_count;
    sd.alive_count = alive_count;
    if player_count > 0 {
        sd.average_sanity = total_sanity / player_count as f32;
    }
}

// ---------------------------------------------------------------------------
// Navigation, AFK Timer & Replay
// ---------------------------------------------------------------------------

fn continue_destination(session_origin: Option<&SessionOrigin>) -> UIContextState {
    if session_origin == Some(&SessionOrigin::MultiplayerLobby) {
        UIContextState::Lobby
    } else {
        UIContextState::MissionSelect
    }
}

pub(crate) fn keyboard(
    app_state: Res<State<UIContextState>>,
    mut app_next_state: ResMut<NextState<UIContextState>>,
    keyboard_input: Res<ButtonInput<KeyCode>>,
    session_origin: Option<Res<SessionOrigin>>,
    mut reveal: Option<ResMut<SummaryRevealState>>,
) {
    if *app_state.get() != UIContextState::Summary {
        return;
    }
    let enter_or_space = keyboard_input.just_pressed(KeyCode::Enter)
        || keyboard_input.just_pressed(KeyCode::NumpadEnter)
        || keyboard_input.just_pressed(KeyCode::Space);
    if enter_or_space {
        if let Some(ref mut r) = reveal
            && !r.is_complete()
        {
            r.skip();
            return;
        }
        if keyboard_input.just_pressed(KeyCode::Enter)
            || keyboard_input.just_pressed(KeyCode::NumpadEnter)
        {
            app_next_state.set(continue_destination(session_origin.as_deref()));
        }
        return;
    }
    if keyboard_input.just_pressed(KeyCode::Escape) {
        app_next_state.set(continue_destination(session_origin.as_deref()));
    }
}

pub(crate) fn skip_reveal_on_click(
    mut ev_mouse_btn: MessageReader<MouseButtonInput>,
    mut reveal: Option<ResMut<SummaryRevealState>>,
) {
    let any_press = ev_mouse_btn
        .read()
        .any(|ev| ev.state == ButtonState::Pressed);
    if any_press
        && let Some(ref mut r) = reveal
        && !r.is_complete()
    {
        r.skip();
    }
}

pub(crate) fn insert_afk_timer(mut commands: Commands) {
    commands.insert_resource(SummaryAfkTimer(Timer::from_seconds(
        SUMMARY_AFK_SECS,
        TimerMode::Once,
    )));
}

pub(crate) fn remove_afk_timer(mut commands: Commands) {
    commands.remove_resource::<SummaryAfkTimer>();
}

pub(crate) fn insert_reveal_state(mut commands: Commands) {
    commands.insert_resource(SummaryRevealState::default());
}

pub(crate) fn remove_reveal_state(mut commands: Commands) {
    commands.remove_resource::<SummaryRevealState>();
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn afk_timeout(
    mut timer: ResMut<SummaryAfkTimer>,
    keyboard_input: Res<ButtonInput<KeyCode>>,
    mut ev_cursor: MessageReader<CursorMoved>,
    mut ev_motion: MessageReader<MouseMotion>,
    mut ev_mouse_btn: MessageReader<MouseButtonInput>,
    mut ev_wheel: MessageReader<MouseWheel>,
    session_origin: Option<Res<SessionOrigin>>,
    mut app_next_state: ResMut<NextState<UIContextState>>,
    mut q_continue_label: Query<&mut Text, With<SummaryContinueLabel>>,
    mut q_progress_bar: Query<(&mut Node, &mut BackgroundColor), With<SummaryContinueProgressBar>>,
    time: Res<Time>,
) {
    let any_key = keyboard_input.get_just_pressed().next().is_some();
    let any_cursor = ev_cursor.read().next().is_some();
    let any_motion = ev_motion.read().next().is_some();
    let any_mouse_click = ev_mouse_btn.read().next().is_some();
    let any_wheel = ev_wheel.read().next().is_some();

    if any_key || any_cursor || any_motion || any_mouse_click || any_wheel {
        timer.0.reset();
    } else {
        timer.0.tick(time.delta());
    }

    let remaining_secs = timer.0.remaining_secs().max(0.0);
    let remaining = remaining_secs.ceil() as u32;
    let progress = (timer.0.elapsed_secs() / SUMMARY_AFK_SECS).clamp(0.0, 1.0);
    for mut text in &mut q_continue_label {
        text.0 = format!("Continue ->  [Enter / Esc] ({remaining}s)");
    }

    let bar_color = if remaining_secs <= 10.0 {
        let pulse = 0.78 + 0.22 * (time.elapsed_secs() * 7.0).sin().abs();
        Color::srgba(0.98, 0.72 * pulse, 0.22, 0.95)
    } else {
        Color::srgba(0.32, 0.82, 0.90, 0.90)
    };
    for (mut node, mut bg) in &mut q_progress_bar {
        node.width = Val::Percent(progress * 100.0);
        *bg = BackgroundColor(bar_color);
    }

    if timer.0.is_finished() {
        app_next_state.set(continue_destination(session_origin.as_deref()));
    }
}

pub(crate) fn handle_continue_button(
    mut commands: Commands,
    mut q_btn: Query<
        (&Interaction, &mut BackgroundColor),
        (Changed<Interaction>, With<SummaryContinueButton>),
    >,
    reveal: Option<Res<SummaryRevealState>>,
    session_origin: Option<Res<SessionOrigin>>,
    mut app_next_state: ResMut<NextState<UIContextState>>,
) {
    for (interaction, mut bg) in &mut q_btn {
        match *interaction {
            Interaction::Pressed => {
                FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.45);
                if reveal
                    .as_deref()
                    .is_none_or(SummaryRevealState::is_complete)
                {
                    app_next_state.set(continue_destination(session_origin.as_deref()));
                }
            }
            Interaction::Hovered => {
                FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.20);
                *bg = BackgroundColor(COLOR_BTN_PRIMARY_HOVER);
            }
            Interaction::None => {
                *bg = BackgroundColor(COLOR_BTN_PRIMARY);
            }
        }
    }
}

fn can_role_replay(
    session_origin: Option<&SessionOrigin>,
    local_player: Option<&LocalPlayer>,
    lobby: Option<&LobbyInfo>,
) -> bool {
    if session_origin != Some(&SessionOrigin::MultiplayerLobby) {
        return true;
    }
    match (local_player, lobby) {
        (Some(lp), Some(li)) => li.leader_uuid == Some(lp.uuid),
        _ => false,
    }
}

pub(crate) fn sync_replay_button_state(
    q_phase: Query<&ServerGamePhase>,
    q_lobby: Query<&LobbyInfo>,
    session_origin: Option<Res<SessionOrigin>>,
    local_player: Option<Res<LocalPlayer>>,
    mut q_btn: Query<
        (&Interaction, &mut BackgroundColor, &mut BorderColor),
        With<SummaryReplayButton>,
    >,
    mut q_label: Query<(&mut Text, &mut TextColor), With<SummaryReplayLabel>>,
) {
    let is_lobby_phase = q_phase.iter().any(|p| *p == ServerGamePhase::Lobby);
    let role_allowed = can_role_replay(
        session_origin.as_deref(),
        local_player.as_deref(),
        q_lobby.iter().next(),
    );
    let ready = is_lobby_phase && role_allowed;

    for (interaction, mut bg, mut border) in &mut q_btn {
        if ready {
            if *interaction == Interaction::None {
                *bg = BackgroundColor(COLOR_BTN_SECONDARY);
            }
            *border = BorderColor::all(COLOR_BORDER_ACCENT);
        } else {
            *bg = BackgroundColor(COLOR_CARD_SUB);
            *border = BorderColor::all(COLOR_BORDER);
        }
    }
    for (mut text, mut color) in &mut q_label {
        if ready {
            if text.0 != "Replay Contract" {
                text.0 = "Replay Contract".to_string();
            }
            *color = TextColor(COLOR_TEXT_PRIMARY);
        } else {
            if text.0 != "Replay Contract (Finalizing...)" {
                text.0 = "Replay Contract (Finalizing...)".to_string();
            }
            *color = TextColor(COLOR_TEXT_MUTED);
        }
    }
}

pub(crate) fn human_gear_kind_name(kind: ungear_core::types::gear::kind::GearKind) -> &'static str {
    use ungear_core::types::gear::kind::GearKind;
    match kind {
        GearKind::Thermometer => "Thermometer",
        GearKind::EMFMeter => "EMF Meter",
        GearKind::Recorder => "Recorder",
        GearKind::Flashlight => "Flashlight",
        GearKind::GeigerCounter => "Geiger Counter",
        GearKind::UVTorch => "UV Torch",
        GearKind::IonMeter => "Ion Meter",
        GearKind::SpiritBox => "Spirit Box",
        GearKind::ThermalImager => "Thermal Imager",
        GearKind::RedTorch => "Red Torch",
        GearKind::Photocam => "Photo Camera",
        GearKind::Compass => "Compass",
        GearKind::EStaticMeter => "E-Static Meter",
        GearKind::Videocam => "Video Camera",
        GearKind::MotionSensor => "Motion Sensor",
        GearKind::RepellentFlask => "Repellent Flask",
        GearKind::QuartzStone => "Quartz Stone",
        GearKind::Salt => "Salt",
        GearKind::SageBundle => "Sage Bundle",
        GearKind::None => "Unknown Gear",
    }
}

#[allow(clippy::too_many_arguments)]
#[derive(Component)]
pub(crate) struct SummaryGearReceiptContainer;

#[derive(Resource, Debug, Default, Clone)]
pub(crate) struct LastRenderedGearReceipt(pub Option<unmission_core::summary::SummaryGearReceipt>);

fn has_gear_receipt_content(receipt: &unmission_core::summary::SummaryGearReceipt) -> bool {
    receipt.outcome.is_some()
        || !receipt.returned.is_empty()
        || !receipt.consumed.is_empty()
        || !receipt.lost.is_empty()
        || !receipt.loaners_used.is_empty()
        || receipt.other_players_lost_count > 0
}

fn spawn_gear_receipt_cells(
    eq: &mut ChildSpawnerCommands,
    ui_assets: &SummaryAssets,
    receipt: &unmission_core::summary::SummaryGearReceipt,
) {
    let mut buckets = vec![
        (
            "Recovered to Locker",
            format_gear_receipt_bucket(&receipt.returned),
            Color::srgb(0.32, 0.86, 0.58),
        ),
        (
            "Consumed",
            format_gear_receipt_bucket(&receipt.consumed),
            Color::srgb(0.96, 0.72, 0.28),
        ),
        (
            "Lost",
            format_gear_receipt_bucket(&receipt.lost),
            Color::srgb(0.94, 0.38, 0.38),
        ),
        (
            "Loaners",
            format_gear_receipt_bucket(&receipt.loaners_used),
            COLOR_TEXT_MUTED,
        ),
    ];
    if receipt.other_players_lost_count > 0 {
        buckets.push((
            "Team Lost",
            format!("{} item(s)", receipt.other_players_lost_count),
            Color::srgb(0.94, 0.38, 0.38),
        ));
    }
    for (label, value, color) in buckets {
        eq.spawn(Node {
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: Val::Px(6.0 * UI_SCALE),
            row_gap: Val::Px(2.0 * UI_SCALE),
            align_items: AlignItems::Center,
            max_width: Val::Percent(100.0),
            ..default()
        })
        .with_children(|cell| {
            cell.spawn((
                Text::new(format!("{label}:")),
                TextFont {
                    font: ui_assets.font_titillium_semibold.clone(),
                    font_size: 13.5 * FONT_SCALE,
                    ..default()
                },
                TextColor(COLOR_TEXT_MUTED),
            ));
            cell.spawn((
                Text::new(value),
                TextFont {
                    font: ui_assets.font_chakra_semibold.clone(),
                    font_size: 13.5 * FONT_SCALE,
                    ..default()
                },
                TextColor(color),
            ));
        });
    }
}

pub(crate) fn reset_last_gear_receipt(mut last: ResMut<LastRenderedGearReceipt>) {
    last.0 = None;
}

/// M-7: Populates or refreshes the Equipment Settlement Receipt card if `MissionGearSettlement`
/// arrives over the network *after* `OnEnter(UIContextState::Summary)`.
pub(crate) fn sync_gear_receipt_card(
    mut commands: Commands,
    sd: Res<SummaryData>,
    ui_assets: Option<Res<SummaryAssets>>,
    mut last: ResMut<LastRenderedGearReceipt>,
    mut q_container: Query<
        (Entity, &mut Node, Option<&Children>),
        With<SummaryGearReceiptContainer>,
    >,
) {
    if last.0.as_ref() == Some(&sd.gear_receipt) {
        return;
    }
    let Some(ui_assets) = ui_assets.as_deref() else {
        return;
    };
    let Ok((ent, mut node, children)) = q_container.single_mut() else {
        return;
    };
    if let Some(children) = children {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }
    if has_gear_receipt_content(&sd.gear_receipt) {
        node.display = Display::Flex;
        commands.entity(ent).with_children(|eq| {
            spawn_gear_receipt_cells(eq, ui_assets, &sd.gear_receipt);
        });
    } else {
        node.display = Display::None;
    }
    last.0 = Some(sd.gear_receipt.clone());
}

fn format_gear_receipt_bucket(items: &[(ungear_core::types::gear::kind::GearKind, u32)]) -> String {
    if items.is_empty() {
        return "None".to_string();
    }
    items
        .iter()
        .map(|(k, qty)| format!("{qty}x {}", human_gear_kind_name(*k)))
        .collect::<Vec<_>>()
        .join(", ")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_replay_button(
    mut commands: Commands,
    mut q_btn: Query<
        (&Interaction, &mut BackgroundColor),
        (Changed<Interaction>, With<SummaryReplayButton>),
    >,
    sd: Res<SummaryData>,
    q_phase: Query<&ServerGamePhase>,
    q_lobby: Query<&LobbyInfo>,
    session_origin: Option<Res<SessionOrigin>>,
    local_player: Option<Res<LocalPlayer>>,
    mut loadout_ctx: Option<ResMut<unloadout_plugin::plugin::LoadoutStagingContext>>,
    mut app_next_state: ResMut<NextState<UIContextState>>,
) {
    let is_lobby_phase = q_phase.iter().any(|p| *p == ServerGamePhase::Lobby);
    let role_allowed = can_role_replay(
        session_origin.as_deref(),
        local_player.as_deref(),
        q_lobby.iter().next(),
    );
    let replay_ready = is_lobby_phase && role_allowed;

    for (interaction, mut bg) in &mut q_btn {
        if !replay_ready {
            *bg = BackgroundColor(COLOR_CARD_SUB);
            continue;
        }
        match *interaction {
            Interaction::Pressed => {
                FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.45);
                if sd.map_path.is_empty() {
                    continue;
                }
                if session_origin.as_deref() == Some(&SessionOrigin::MultiplayerLobby) {
                    app_next_state.set(UIContextState::Lobby);
                    continue;
                }
                if let Some(ref mut ctx) = loadout_ctx {
                    let display_name = std::path::Path::new(&sd.map_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&sd.map_path)
                        .to_string();
                    **ctx = unloadout_plugin::plugin::LoadoutStagingContext {
                        mode: unloadout_plugin::plugin::LoadoutStagingMode::SoloPreLaunch,
                        map_filepath: sd.map_path.clone(),
                        map_display_name: display_name,
                        difficulty: sd.difficulty.0,
                        required_deposit: sd.required_deposit,
                        return_state: UIContextState::MissionSelect,
                    };
                }
                app_next_state.set(UIContextState::LoadoutStaging);
            }
            Interaction::Hovered => {
                FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.20);
                *bg = BackgroundColor(COLOR_BTN_SECONDARY_HOVER);
            }
            Interaction::None => {
                *bg = BackgroundColor(COLOR_BTN_SECONDARY);
            }
        }
    }
}

pub(crate) fn handle_floor_pill_clicks(
    mut commands: Commands,
    q_btns: Query<(&Interaction, &SummaryFloorButton), Changed<Interaction>>,
    mut floor_state: ResMut<SummaryFloorState>,
) {
    for (interaction, btn) in q_btns.iter() {
        match *interaction {
            Interaction::Pressed => {
                FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.40);
                floor_state.selected_floor = Some(btn.0);
            }
            Interaction::Hovered => {
                FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.18);
            }
            Interaction::None => {}
        }
    }
}

// ---------------------------------------------------------------------------
// After-Action Case File UI Builder
// ---------------------------------------------------------------------------

fn format_signed_dollars(amount: i64) -> String {
    if amount > 0 {
        format!("+${}", format_commas(amount))
    } else if amount < 0 {
        format!("-${}", format_commas(-amount))
    } else {
        "$0".to_string()
    }
}

fn format_commas(value: i64) -> String {
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if neg {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        let rem = digits.len() - i;
        if i > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn verdict_banner(rsd: &SummaryData) -> (&'static str, Color) {
    let incapacitated = rsd.local_player_died || (rsd.player_count > 0 && rsd.alive_count == 0);
    if incapacitated {
        ("TEAM INCAPACITATED", COLOR_CRIMSON)
    } else if rsd.mission_successful {
        ("CONTRACT RESOLVED", COLOR_EMERALD)
    } else {
        ("EMERGENCY ABORT", COLOR_AMBER)
    }
}

fn pin_visual(kind: ForensicPinKind) -> (&'static str, Color) {
    match kind {
        ForensicPinKind::TrueBreach => ("*", COLOR_CRIMSON),
        ForensicPinKind::AttractiveObject => ("◆", COLOR_EMERALD),
        ForensicPinKind::RepulsiveObject => ("◇", COLOR_AMBER),
        ForensicPinKind::AbandonedGear => ("X", Color::srgb(1.0, 0.56, 0.22)),
    }
}

fn pin_normalized_xy(floor: &ForensicFloorInfo, x: f32, y: f32) -> (f32, f32) {
    let w = floor.width_tiles();
    let h = floor.height_tiles();
    let nx = ((x - floor.min_x as f32 + 0.5) / w).clamp(0.03, 0.97);
    let ny = ((floor.max_y as f32 - y + 0.5) / h).clamp(0.03, 0.97);
    (nx * 100.0, ny * 100.0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_ui(
    mut commands: Commands,
    ui_assets: Res<SummaryAssets>,
    rsd: Res<SummaryData>,
    maps: Option<Res<Maps>>,
    session_origin: Option<Res<SessionOrigin>>,
    local_player: Option<Res<LocalPlayer>>,
    q_lobby: Query<&LobbyInfo>,
    q_phase: Query<&ServerGamePhase>,
    player_profile: Option<Res<unprofile_core::store::PlayerProfileStore>>,
    floor_state: Res<SummaryFloorState>,
    textures: Res<SummaryBlueprintTextures>,
) {
    let (verdict_text, verdict_color) = verdict_banner(&rsd);
    let map_name = maps
        .as_deref()
        .and_then(|m| m.maps.iter().find(|entry| entry.path == rsd.map_path))
        .map_or("Unknown Contract Site", |m| m.name.as_str());

    let net_change = rsd.take_home_bank_payout;
    let role_allowed = can_role_replay(
        session_origin.as_deref(),
        local_player.as_deref(),
        q_lobby.iter().next(),
    );
    let is_lobby_phase = q_phase.iter().any(|p| *p == ServerGamePhase::Lobby);
    let can_afford_replay = player_profile.as_deref().is_none_or(|_| {
        let needed = rsd.required_deposit.max(0);
        needed == 0 || rsd.new_insurance_reserve.max(0) + rsd.final_bank_total >= needed
    });

    let active_floor_num = floor_state
        .selected_floor
        .or_else(|| rsd.forensic.floors.first().map(|f| f.tmx_floor));

    let progress = if rsd.player_level_progress_after.is_finite() {
        rsd.player_level_progress_after
    } else {
        0.0
    };
    let level_pct = (progress.clamp(0.0, 1.0) * 100.0).round() as u32;

    commands
        .spawn((
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::SpaceBetween,
                row_gap: Val::Px(10.0 * UI_SCALE),
                padding: UiRect::all(Val::Px(18.0 * UI_SCALE)),
                ..default()
            },
            BackgroundColor(COLOR_BACKDROP),
            ZIndex(500),
            SummaryUI,
        ))
        .with_children(|root| {
            // =================================================================
            // 1. HEADER CARD — Verdict, Grade, Metadata, Score & XP Bar
            // =================================================================
            root.spawn((
                Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(6.0 * UI_SCALE),
                    padding: UiRect::axes(Val::Px(16.0 * UI_SCALE), Val::Px(12.0 * UI_SCALE)),
                    border: UiRect::all(Val::Px(1.5)),
                    ..default()
                },
                BackgroundColor(COLOR_CARD_BG),
                BorderColor::all(COLOR_BORDER_ACCENT),
            ))
            .with_children(|hdr| {
                // Row 1: Verdict Badge + Grade Badge
                hdr.spawn(Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Row,
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|row| {
                    row.spawn(Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(12.0 * UI_SCALE),
                        ..default()
                    })
                    .with_children(|left| {
                        left.spawn((
                            Node {
                                padding: UiRect::axes(
                                    Val::Px(10.0 * UI_SCALE),
                                    Val::Px(4.0 * UI_SCALE),
                                ),
                                border: UiRect::all(Val::Px(1.5)),
                                ..default()
                            },
                            BackgroundColor(COLOR_CARD_SUB),
                            BorderColor::all(verdict_color),
                            SummaryHeaderVerdictBadge,
                        ))
                        .with_children(|badge| {
                            badge.spawn((
                                Text::new(verdict_text),
                                TextFont {
                                    font: ui_assets.font_chakra_semibold.clone(),
                                    font_size: 20.0 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(verdict_color),
                            ));
                        });

                        left.spawn((
                            Text::new("AFTER-ACTION CASE FILE"),
                            TextFont {
                                font: ui_assets.font_victor_mono_semibold.clone(),
                                font_size: 13.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_TEXT_MUTED),
                        ));
                    });

                    // Grade Badge (preserves "Grade Achieved: X" prefix for SummaryPerception)
                    row.spawn((
                        Node {
                            padding: UiRect::axes(
                                Val::Px(12.0 * UI_SCALE),
                                Val::Px(4.0 * UI_SCALE),
                            ),
                            border: UiRect::all(Val::Px(1.5)),
                            ..default()
                        },
                        BackgroundColor(COLOR_CARD_SUB),
                        BorderColor::all(rsd.grade_achieved.color()),
                        SummaryGradeBadge,
                    ))
                    .with_children(|grade_box| {
                        grade_box.spawn((
                            Text::new(format!("Grade Achieved: {}", rsd.grade_achieved)),
                            TextFont {
                                font: ui_assets.font_chakra_semibold.clone(),
                                font_size: 18.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(rsd.grade_achieved.color()),
                            SummaryUIType::GradeAchieved,
                        ));
                    });
                });

                // Row 2: Map · Difficulty · Time · Alive · Avg Sanity
                hdr.spawn(Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: Val::Px(18.0 * UI_SCALE),
                    ..default()
                })
                .with_children(|meta| {
                    let meta_font = TextFont {
                        font: ui_assets.font_titillium_regular.clone(),
                        font_size: 15.0 * FONT_SCALE,
                        ..default()
                    };
                    meta.spawn((
                        Text::new(format!("Map: {map_name}")),
                        meta_font.clone(),
                        TextColor(COLOR_TEXT_PRIMARY),
                        SummaryUIType::MapMissionName,
                    ));
                    meta.spawn((
                        Text::new(format!(
                            "Difficulty: {}",
                            rsd.difficulty.0.difficulty_name()
                        )),
                        meta_font.clone(),
                        TextColor(COLOR_TEXT_MUTED),
                        SummaryUIType::DifficultyName,
                    ));
                    meta.spawn((
                        Text::new(format!("Time taken: {}", format_time(rsd.time_taken_secs))),
                        meta_font.clone(),
                        TextColor(COLOR_TEXT_MUTED),
                        SummaryUIType::TimeTaken,
                    ));
                    meta.spawn((
                        Text::new(format!(
                            "Players Alive: {}/{}",
                            rsd.alive_count, rsd.player_count
                        )),
                        meta_font.clone(),
                        TextColor(COLOR_TEXT_MUTED),
                        SummaryUIType::PlayersAlive,
                    ));
                    meta.spawn((
                        Text::new(format!("Average Sanity: {:.1}%", rsd.average_sanity)),
                        meta_font,
                        TextColor(COLOR_TEXT_MUTED),
                        SummaryUIType::AvgSanity,
                    ));
                });

                // Row 3: Final Score + XP Progress Bar
                hdr.spawn(Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(16.0 * UI_SCALE),
                    ..default()
                })
                .with_children(|xp_row| {
                    xp_row.spawn((
                        Text::new(format!(
                            "Final Score: {} x {:.1} = {}",
                            rsd.base_score, rsd.difficulty_multiplier, rsd.animated_final_score
                        )),
                        TextFont {
                            font: ui_assets.font_victor_mono.clone(),
                            font_size: 14.0 * FONT_SCALE,
                            ..default()
                        },
                        TextColor(COLOR_ACCENT_TEAL),
                        SummaryUIType::FinalScore,
                    ));

                    // XP bar track
                    xp_row
                        .spawn((
                            Node {
                                width: Val::Px(180.0 * UI_SCALE),
                                height: Val::Px(10.0 * UI_SCALE),
                                border: UiRect::all(Val::Px(1.0)),
                                ..default()
                            },
                            BackgroundColor(COLOR_CARD_SUB),
                            BorderColor::all(COLOR_BORDER),
                        ))
                        .with_children(|track| {
                            track.spawn((
                                Node {
                                    width: Val::Percent(level_pct as f32),
                                    height: Val::Percent(100.0),
                                    ..default()
                                },
                                BackgroundColor(COLOR_ACCENT_TEAL),
                                SummaryXpFillBar,
                            ));
                        });

                    xp_row.spawn((
                        Text::new(format!(
                            "Lv. {} ({}%)",
                            rsd.player_level_after.max(1),
                            level_pct
                        )),
                        TextFont {
                            font: ui_assets.font_victor_mono_semibold.clone(),
                            font_size: 13.0 * FONT_SCALE,
                            ..default()
                        },
                        TextColor(COLOR_TEXT_PRIMARY),
                        SummaryUIType::XpLevelLabel,
                    ));
                });
            });

            // =================================================================
            // 2. MAIN 2-COLUMN BODY — Forensic Floorplan (L) + Ledger (R)
            // =================================================================
            root.spawn(Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                flex_shrink: 1.0,
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(14.0 * UI_SCALE),
                min_height: Val::Px(0.0),
                overflow: Overflow::clip(),
                ..default()
            })
            .with_children(|body| {
                // -------------------------------------------------------------
                // LEFT COLUMN: Forensic Debrief & Floorplan
                // -------------------------------------------------------------
                body.spawn((
                    Node {
                        width: Val::Percent(52.0),
                        height: Val::Percent(100.0),
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(8.0 * UI_SCALE),
                        padding: UiRect::all(Val::Px(12.0 * UI_SCALE)),
                        border: UiRect::all(Val::Px(1.0)),
                        ..default()
                    },
                    BackgroundColor(COLOR_CARD_BG),
                    BorderColor::all(COLOR_BORDER),
                ))
                .with_children(|left| {
                    // Card header + clickable floor pills
                    left.spawn(Node {
                        width: Val::Percent(100.0),
                        flex_direction: FlexDirection::Row,
                        justify_content: JustifyContent::SpaceBetween,
                        align_items: AlignItems::Center,
                        ..default()
                    })
                    .with_children(|top| {
                        top.spawn((
                            Text::new("FORENSIC DEBRIEF & FLOORPLAN"),
                            TextFont {
                                font: ui_assets.font_chakra_semibold.clone(),
                                font_size: 16.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_ACCENT_TEAL),
                        ));

                        top.spawn(Node {
                            flex_direction: FlexDirection::Row,
                            column_gap: Val::Px(6.0 * UI_SCALE),
                            ..default()
                        })
                        .with_children(|pills| {
                            for floor in &rsd.forensic.floors {
                                let is_active = active_floor_num == Some(floor.tmx_floor);
                                pills
                                    .spawn((
                                        Button,
                                        Node {
                                            padding: UiRect::axes(
                                                Val::Px(8.0 * UI_SCALE),
                                                Val::Px(3.0 * UI_SCALE),
                                            ),
                                            border: UiRect::all(Val::Px(1.0)),
                                            ..default()
                                        },
                                        BackgroundColor(if is_active {
                                            COLOR_PILL_ACTIVE
                                        } else {
                                            COLOR_PILL_INACTIVE
                                        }),
                                        BorderColor::all(if is_active {
                                            COLOR_ACCENT_TEAL
                                        } else {
                                            COLOR_BORDER
                                        }),
                                        SummaryFloorButton(floor.tmx_floor),
                                    ))
                                    .with_children(|btn| {
                                        btn.spawn((
                                            Text::new(floor.label.clone()),
                                            TextFont {
                                                font: ui_assets.font_victor_mono_semibold.clone(),
                                                font_size: 12.0 * FONT_SCALE,
                                                ..default()
                                            },
                                            TextColor(COLOR_TEXT_PRIMARY),
                                        ));
                                    });
                            }
                        });
                    });

                    // Blueprint viewport with pin overlay
                    left.spawn((
                        Node {
                            width: Val::Percent(100.0),
                            flex_grow: 1.0,
                            min_height: Val::Px(140.0 * UI_SCALE),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(Val::Px(1.0)),
                            overflow: Overflow::clip(),
                            ..default()
                        },
                        BackgroundColor(COLOR_CARD_SUB),
                        BorderColor::all(COLOR_BORDER),
                    ))
                    .with_children(|vp| {
                        if let Some(floor_num) = active_floor_num
                            && let Some(tex) = textures.floors.get(&floor_num)
                        {
                            let aspect = rsd
                                .forensic
                                .floors
                                .iter()
                                .find(|f| f.tmx_floor == floor_num)
                                .filter(|f| f.tex_w > 0 && f.tex_h > 0)
                                .map(|f| f.tex_w as f32 / f.tex_h as f32);
                            vp.spawn((
                                ImageNode {
                                    image: tex.clone(),
                                    ..default()
                                },
                                Node {
                                    height: Val::Percent(100.0),
                                    max_width: Val::Percent(100.0),
                                    max_height: Val::Percent(100.0),
                                    aspect_ratio: aspect,
                                    position_type: PositionType::Relative,
                                    ..default()
                                },
                                SummaryBlueprintImage,
                            ))
                            .with_children(|img_node| {
                                img_node.spawn((
                                    Node {
                                        position_type: PositionType::Absolute,
                                        width: Val::Percent(100.0),
                                        height: Val::Percent(100.0),
                                        ..default()
                                    },
                                    SummaryBlueprintPinsContainer,
                                ));
                            });
                        } else {
                            vp.spawn((
                                Text::new("Blueprint telemetry unavailable for this contract."),
                                TextFont {
                                    font: ui_assets.font_victor_mono.clone(),
                                    font_size: 13.0 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(COLOR_TEXT_MUTED),
                            ));
                        }
                    });

                    // Compact Forensic Pin Legend
                    left.spawn(Node {
                        width: Val::Percent(100.0),
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: Val::Px(12.0 * UI_SCALE),
                        row_gap: Val::Px(3.0 * UI_SCALE),
                        ..default()
                    })
                    .with_children(|legend| {
                        let leg_font = TextFont {
                            font: ui_assets.font_victor_mono.clone(),
                            font_size: 11.5 * FONT_SCALE,
                            ..default()
                        };
                        if let Some(breach) = rsd.forensic.breach_pins.first() {
                            legend.spawn((
                                Text::new(format!(
                                    "* Breach: {} ({})",
                                    breach.room_name,
                                    untruckui_plugin::format_tmx_floor_short(breach.tmx_floor)
                                )),
                                leg_font.clone(),
                                TextColor(COLOR_CRIMSON),
                            ));
                        }
                        let attr_count = rsd
                            .forensic
                            .haunted_object_pins
                            .iter()
                            .filter(|p| p.kind == ForensicPinKind::AttractiveObject)
                            .count();
                        let rep_count = rsd
                            .forensic
                            .haunted_object_pins
                            .iter()
                            .filter(|p| p.kind == ForensicPinKind::RepulsiveObject)
                            .count();
                        legend.spawn((
                            Text::new(format!("◆ Attractive: {attr_count}")),
                            leg_font.clone(),
                            TextColor(COLOR_EMERALD),
                        ));
                        legend.spawn((
                            Text::new(format!("◇ Repulsive: {rep_count}")),
                            leg_font.clone(),
                            TextColor(COLOR_AMBER),
                        ));
                        legend.spawn((
                            Text::new(format!("X Abandoned Gear: {}", rsd.abandoned_gear_count)),
                            leg_font,
                            TextColor(if rsd.abandoned_gear_count > 0 {
                                Color::srgb(1.0, 0.56, 0.22)
                            } else {
                                COLOR_TEXT_MUTED
                            }),
                        ));
                    });

                    // Entity & Evidence Deduction Audit Box
                    left.spawn((
                        Node {
                            width: Val::Percent(100.0),
                            flex_direction: FlexDirection::Column,
                            row_gap: Val::Px(6.0 * UI_SCALE),
                            padding: UiRect::all(Val::Px(10.0 * UI_SCALE)),
                            border: UiRect::all(Val::Px(1.0)),
                            ..default()
                        },
                        BackgroundColor(COLOR_CARD_SUB),
                        BorderColor::all(COLOR_BORDER),
                    ))
                    .with_children(|audit| {
                        // Ghost identity & expulsion count (preserves exact prefixes for SummaryPerception)
                        audit
                            .spawn(Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Row,
                                justify_content: JustifyContent::SpaceBetween,
                                align_items: AlignItems::Center,
                                ..default()
                            })
                            .with_children(|erow| {
                                let ghost_str = if rsd.ghost_types.is_empty() {
                                    "Unknown".to_string()
                                } else {
                                    rsd.ghost_types
                                        .iter()
                                        .map(|g: &GhostType| g.to_string())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                };
                                erow.spawn((
                                    Text::new(format!("Ghost: {ghost_str}")),
                                    TextFont {
                                        font: ui_assets.font_titillium_semibold.clone(),
                                        font_size: 16.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_TEXT_PRIMARY),
                                    SummaryUIType::GhostList,
                                ));

                                erow.spawn((
                                    Text::new(format!(
                                        "Ghosts unhaunted: {}/{}",
                                        rsd.ghosts_unhaunted,
                                        rsd.ghost_types.len()
                                    )),
                                    TextFont {
                                        font: ui_assets.font_victor_mono.clone(),
                                        font_size: 13.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_TEXT_MUTED),
                                    SummaryUIType::GhostUnhaunted,
                                ));
                            });

                        // Evidence chips comparing true evidences vs crew's GhostGuess
                        audit
                            .spawn(Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Row,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: Val::Px(6.0 * UI_SCALE),
                                row_gap: Val::Px(4.0 * UI_SCALE),
                                ..default()
                            })
                            .with_children(|chips| {
                                for (chip_idx, entry) in
                                    rsd.forensic.evidence_audit.iter().enumerate()
                                {
                                    let (label, color) = match entry.status {
                                        ForensicEvidenceStatus::Confirmed => (
                                            format!("[+] {}", entry.evidence.name()),
                                            COLOR_EMERALD,
                                        ),
                                        ForensicEvidenceStatus::Missed => (
                                            format!("[-] {} (Missed)", entry.evidence.name()),
                                            COLOR_TEXT_MUTED,
                                        ),
                                        ForensicEvidenceStatus::WronglyDiscarded => (
                                            format!("[!] {} (Discarded)", entry.evidence.name()),
                                            COLOR_AMBER,
                                        ),
                                        ForensicEvidenceStatus::FalseMark => (
                                            format!(
                                                "[!] {} (Wrongly Marked)",
                                                entry.evidence.name()
                                            ),
                                            COLOR_CRIMSON,
                                        ),
                                    };
                                    chips
                                        .spawn((
                                            Node {
                                                padding: UiRect::axes(
                                                    Val::Px(6.0 * UI_SCALE),
                                                    Val::Px(2.0 * UI_SCALE),
                                                ),
                                                border: UiRect::all(Val::Px(1.0)),
                                                ..default()
                                            },
                                            BackgroundColor(COLOR_CARD_BG),
                                            BorderColor::all(color),
                                            SummaryEvidenceChip(chip_idx),
                                        ))
                                        .with_children(|chip| {
                                            chip.spawn((
                                                Text::new(label),
                                                TextFont {
                                                    font: ui_assets.font_victor_mono.clone(),
                                                    font_size: 11.5 * FONT_SCALE,
                                                    ..default()
                                                },
                                                TextColor(color),
                                            ));
                                        });
                                }
                            });
                    });
                });

                // -------------------------------------------------------------
                // RIGHT COLUMN: Contract & Insurance Ledger
                // -------------------------------------------------------------
                body.spawn((
                    Node {
                        width: Val::Percent(48.0),
                        height: Val::Percent(100.0),
                        flex_direction: FlexDirection::Column,
                        justify_content: JustifyContent::SpaceBetween,
                        row_gap: Val::Px(8.0 * UI_SCALE),
                        padding: UiRect::all(Val::Px(14.0 * UI_SCALE)),
                        border: UiRect::all(Val::Px(1.0)),
                        ..default()
                    },
                    BackgroundColor(COLOR_CARD_BG),
                    BorderColor::all(COLOR_BORDER),
                ))
                .with_children(|right| {
                    right
                        .spawn(Node {
                            width: Val::Percent(100.0),
                            flex_direction: FlexDirection::Column,
                            row_gap: Val::Px(6.0 * UI_SCALE),
                            ..default()
                        })
                        .with_children(|ledger| {
                            ledger.spawn((
                                Text::new("CONTRACT & INSURANCE LEDGER"),
                                TextFont {
                                    font: ui_assets.font_chakra_semibold.clone(),
                                    font_size: 16.0 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(COLOR_ACCENT_TEAL),
                            ));

                            let has_emergency = rsd
                                .ledger_items
                                .iter()
                                .any(|i| i.category == SummaryLineCategory::EmergencyBill);
                            let mut ledger_order: usize = 0;

                            if !has_emergency {
                                spawn_ledger_section_header(ledger, &ui_assets, "OBJECTIVES");
                                let mut any_obj = false;
                                for item in rsd
                                    .ledger_items
                                    .iter()
                                    .filter(|i| i.category == SummaryLineCategory::Objective)
                                {
                                    any_obj = true;
                                    spawn_ledger_row(
                                        ledger,
                                        &ui_assets,
                                        &format!("+ {}", item.label),
                                        item.amount,
                                        true,
                                        COLOR_EMERALD,
                                        ledger_order,
                                    );
                                    ledger_order += 1;
                                }
                                if !any_obj {
                                    spawn_ledger_row(
                                        ledger,
                                        &ui_assets,
                                        "No objectives completed",
                                        0,
                                        false,
                                        COLOR_TEXT_MUTED,
                                        ledger_order,
                                    );
                                    ledger_order += 1;
                                }

                                spawn_ledger_section_header(
                                    ledger,
                                    &ui_assets,
                                    "DEDUCTIONS & DAMAGES",
                                );
                                for item in rsd
                                    .ledger_items
                                    .iter()
                                    .filter(|i| i.category == SummaryLineCategory::Deduction)
                                {
                                    let color = if item.amount < 0 {
                                        COLOR_AMBER
                                    } else {
                                        COLOR_TEXT_MUTED
                                    };
                                    spawn_ledger_row(
                                        ledger,
                                        &ui_assets,
                                        &format!("- {}", item.label),
                                        item.amount,
                                        true,
                                        color,
                                        ledger_order,
                                    );
                                    ledger_order += 1;
                                }
                            } else {
                                spawn_ledger_section_header(
                                    ledger,
                                    &ui_assets,
                                    "EMERGENCY & TRAUMA BILLING",
                                );
                                for item in rsd
                                    .ledger_items
                                    .iter()
                                    .filter(|i| i.category == SummaryLineCategory::EmergencyBill)
                                {
                                    let color = if item.amount < 0 {
                                        COLOR_CRIMSON
                                    } else {
                                        COLOR_TEXT_MUTED
                                    };
                                    spawn_ledger_row(
                                        ledger,
                                        &ui_assets,
                                        &format!("- {}", item.label),
                                        item.amount,
                                        true,
                                        color,
                                        ledger_order,
                                    );
                                    ledger_order += 1;
                                }
                            }

                            // Divider
                            ledger.spawn((
                                Node {
                                    width: Val::Percent(100.0),
                                    height: Val::Px(1.0),
                                    margin: UiRect::vertical(Val::Px(4.0 * UI_SCALE)),
                                    ..default()
                                },
                                BackgroundColor(COLOR_BORDER),
                            ));

                            // Insurance Reserve settlement summary (reads authoritative SummaryData fields)
                            let is_claim = rsd.claimed_from_reserve > 0
                                || has_emergency
                                || rsd.local_player_died
                                || (rsd.player_count > 0 && rsd.alive_count == 0);
                            let max_res = if rsd.max_insurance_reserve > 0 {
                                rsd.max_insurance_reserve
                            } else {
                                uncareer_core::progression::max_insurance_reserve(
                                    rsd.player_level_after.max(1),
                                )
                            };
                            let after_res = rsd.new_insurance_reserve.max(0);
                            let reserve_status_val = format!(
                                "${} / ${}",
                                format_commas(after_res),
                                format_commas(max_res)
                            );
                            if !is_claim {
                                spawn_ledger_section_header(
                                    ledger,
                                    &ui_assets,
                                    "INSURANCE RESERVE",
                                );
                                let withholding_label = if rsd.insurance_reserve_withheld == 0
                                    && after_res >= max_res
                                    && rsd.take_home_bank_payout > 0
                                {
                                    "MAXED — $0 withheld".to_string()
                                } else {
                                    format_signed_dollars(-rsd.insurance_reserve_withheld.max(0))
                                };
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    "Insurance Reserve (20%)",
                                    &withholding_label,
                                    COLOR_TEXT_MUTED,
                                    SummaryUIType::DepositStashed,
                                );
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    "Take-Home Pay (Bank)",
                                    &format_signed_dollars(rsd.take_home_bank_payout),
                                    COLOR_EMERALD,
                                    SummaryUIType::DepositReturned,
                                );
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    "Insurance Reserve",
                                    &reserve_status_val,
                                    COLOR_ACCENT_TEAL,
                                    SummaryUIType::DepositStashed,
                                );
                            } else {
                                spawn_ledger_section_header(
                                    ledger,
                                    &ui_assets,
                                    "INSURANCE RESERVE CLAIM",
                                );
                                let claim_amt = rsd.claimed_from_reserve.max(0);
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    "Claimed From Insurance Reserve",
                                    &format_signed_dollars(-claim_amt),
                                    COLOR_CRIMSON,
                                    SummaryUIType::DepositStashed,
                                );
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    "Remaining Insurance Reserve",
                                    &reserve_status_val,
                                    COLOR_AMBER,
                                    SummaryUIType::DepositStashed,
                                );
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    "Permanent Hardware",
                                    "Recovered to Locker",
                                    COLOR_EMERALD,
                                    SummaryUIType::DepositReturned,
                                );
                            }
                        });

                    // Bottom totals box (Net Payout & New Bank Balance)
                    right
                        .spawn((
                            Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Column,
                                row_gap: Val::Px(6.0 * UI_SCALE),
                                padding: UiRect::all(Val::Px(10.0 * UI_SCALE)),
                                border: UiRect::all(Val::Px(1.5)),
                                ..default()
                            },
                            BackgroundColor(COLOR_CARD_SUB),
                            BorderColor::all(COLOR_BORDER_ACCENT),
                        ))
                        .with_children(|totals| {
                            let net_color = if net_change > 0 {
                                COLOR_EMERALD
                            } else if net_change < 0 {
                                COLOR_CRIMSON
                            } else {
                                COLOR_TEXT_PRIMARY
                            };
                            totals
                                .spawn(Node {
                                    width: Val::Percent(100.0),
                                    flex_direction: FlexDirection::Row,
                                    justify_content: JustifyContent::SpaceBetween,
                                    ..default()
                                })
                                .with_children(|row| {
                                    row.spawn((
                                        Text::new("NET PAYOUT"),
                                        TextFont {
                                            font: ui_assets.font_chakra_semibold.clone(),
                                            font_size: 17.0 * FONT_SCALE,
                                            ..default()
                                        },
                                        TextColor(COLOR_TEXT_PRIMARY),
                                    ));
                                    row.spawn((
                                        Text::new(format_signed_dollars(net_change)),
                                        TextFont {
                                            font: ui_assets.font_victor_mono_semibold.clone(),
                                            font_size: 18.0 * FONT_SCALE,
                                            ..default()
                                        },
                                        TextColor(net_color),
                                        SummaryUIType::NetChange,
                                    ));
                                });

                            totals
                                .spawn(Node {
                                    width: Val::Percent(100.0),
                                    flex_direction: FlexDirection::Row,
                                    justify_content: JustifyContent::SpaceBetween,
                                    ..default()
                                })
                                .with_children(|row| {
                                    row.spawn((
                                        Text::new("NEW BANK BALANCE"),
                                        TextFont {
                                            font: ui_assets.font_titillium_semibold.clone(),
                                            font_size: 15.0 * FONT_SCALE,
                                            ..default()
                                        },
                                        TextColor(COLOR_TEXT_MUTED),
                                    ));
                                    row.spawn((
                                        Text::new(format!(
                                            "${}",
                                            format_commas(rsd.final_bank_total)
                                        )),
                                        TextFont {
                                            font: ui_assets.font_victor_mono_semibold.clone(),
                                            font_size: 17.0 * FONT_SCALE,
                                            ..default()
                                        },
                                        TextColor(COLOR_ACCENT_TEAL),
                                        SummaryUIType::FinalBankTotal,
                                    ));
                                });
                        });
                });
            });

            // =================================================================
            // 2.5. EQUIPMENT SETTLEMENT RECEIPT CARD (Spec 19, updated live on late arrival)
            // =================================================================
            let show_receipt = has_gear_receipt_content(&rsd.gear_receipt);
            root.spawn((
                Node {
                    width: Val::Percent(100.0),
                    display: if show_receipt {
                        Display::Flex
                    } else {
                        Display::None
                    },
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::FlexStart,
                    align_items: AlignItems::Center,
                    row_gap: Val::Px(4.0 * UI_SCALE),
                    column_gap: Val::Px(14.0 * UI_SCALE),
                    padding: UiRect::axes(Val::Px(14.0 * UI_SCALE), Val::Px(6.0 * UI_SCALE)),
                    border: UiRect::all(Val::Px(1.0)),
                    ..default()
                },
                BackgroundColor(COLOR_CARD_SUB),
                BorderColor::all(COLOR_BORDER),
                SummaryGearReceiptContainer,
            ))
            .with_children(|eq| {
                if show_receipt {
                    spawn_gear_receipt_cells(eq, &ui_assets, &rsd.gear_receipt);
                }
            });

            // =================================================================
            // 3. FOOTER BAR — Clickable [ Replay Contract ] & [ Continue -> ]
            // =================================================================
            root.spawn(Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                column_gap: Val::Px(20.0 * UI_SCALE),
                padding: UiRect::top(Val::Px(4.0 * UI_SCALE)),
                ..default()
            })
            .with_children(|footer| {
                if role_allowed && !rsd.map_path.is_empty() && can_afford_replay {
                    let (btn_bg, btn_border, label_text, label_color) = if is_lobby_phase {
                        (
                            COLOR_BTN_SECONDARY,
                            COLOR_BORDER_ACCENT,
                            "Replay Contract",
                            COLOR_TEXT_PRIMARY,
                        )
                    } else {
                        (
                            COLOR_CARD_SUB,
                            COLOR_BORDER,
                            "Replay Contract (Finalizing...)",
                            COLOR_TEXT_MUTED,
                        )
                    };
                    footer
                        .spawn((
                            Button,
                            Node {
                                padding: UiRect::axes(
                                    Val::Px(20.0 * UI_SCALE),
                                    Val::Px(10.0 * UI_SCALE),
                                ),
                                border: UiRect::all(Val::Px(1.5)),
                                ..default()
                            },
                            BackgroundColor(btn_bg),
                            BorderColor::all(btn_border),
                            SummaryReplayButton,
                        ))
                        .with_children(|btn| {
                            btn.spawn((
                                Text::new(label_text),
                                TextFont {
                                    font: ui_assets.font_chakra_semibold.clone(),
                                    font_size: 16.0 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(label_color),
                                SummaryReplayLabel,
                            ));
                        });
                }

                footer
                    .spawn((
                        Button,
                        Node {
                            padding: UiRect::axes(
                                Val::Px(24.0 * UI_SCALE),
                                Val::Px(10.0 * UI_SCALE),
                            ),
                            border: UiRect::all(Val::Px(1.5)),
                            position_type: PositionType::Relative,
                            overflow: Overflow::clip(),
                            ..default()
                        },
                        BackgroundColor(COLOR_BTN_PRIMARY),
                        BorderColor::all(COLOR_ACCENT_TEAL),
                        SummaryContinueButton,
                    ))
                    .with_children(|btn| {
                        btn.spawn((
                            Text::new(format!(
                                "Continue ->  [Enter / Esc] ({}s)",
                                SUMMARY_AFK_SECS as u32
                            )),
                            TextFont {
                                font: ui_assets.font_chakra_semibold.clone(),
                                font_size: 16.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_TEXT_PRIMARY),
                            SummaryContinueLabel,
                        ));
                        btn.spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: Val::Px(0.0),
                                bottom: Val::Px(0.0),
                                width: Val::Percent(0.0),
                                height: Val::Px(3.0 * UI_SCALE),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.32, 0.82, 0.90, 0.90)),
                            SummaryContinueProgressBar,
                        ));
                    });
            });
        });

    info!("After-Action Case File Summary UI loaded");
}

fn spawn_ledger_section_header(
    parent: &mut ChildSpawnerCommands,
    ui_assets: &SummaryAssets,
    title: &str,
) {
    parent.spawn((
        Text::new(title),
        TextFont {
            font: ui_assets.font_victor_mono_semibold.clone(),
            font_size: 11.5 * FONT_SCALE,
            ..default()
        },
        TextColor(COLOR_TEXT_MUTED),
        Node {
            margin: UiRect::top(Val::Px(4.0 * UI_SCALE)),
            ..default()
        },
    ));
}

fn spawn_ledger_row(
    parent: &mut ChildSpawnerCommands,
    ui_assets: &SummaryAssets,
    label: &str,
    target_amount: i64,
    signed: bool,
    value_color: Color,
    order: usize,
) {
    let initial_value = if signed {
        format_signed_dollars(target_amount)
    } else {
        format!("${}", format_commas(target_amount))
    };
    parent
        .spawn((
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                ..default()
            },
            SummaryLedgerRow { order },
        ))
        .with_children(|row| {
            row.spawn((
                Text::new(label),
                TextFont {
                    font: ui_assets.font_titillium_regular.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(COLOR_TEXT_PRIMARY),
            ));
            row.spawn((
                Text::new(initial_value),
                TextFont {
                    font: ui_assets.font_victor_mono.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(value_color),
                SummaryLedgerValue {
                    order,
                    target_amount,
                    signed,
                },
            ));
        });
}

fn spawn_tagged_ledger_row(
    parent: &mut ChildSpawnerCommands,
    ui_assets: &SummaryAssets,
    label: &str,
    value: &str,
    value_color: Color,
    tag: SummaryUIType,
) {
    parent
        .spawn(Node {
            width: Val::Percent(100.0),
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|row| {
            row.spawn((
                Text::new(label),
                TextFont {
                    font: ui_assets.font_titillium_regular.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(COLOR_TEXT_MUTED),
            ));
            row.spawn((
                Text::new(value),
                TextFont {
                    font: ui_assets.font_victor_mono.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(value_color),
                tag,
            ));
        });
}

// ---------------------------------------------------------------------------
// Reactive Floorplan & Live Text Sync
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_floorplan_view(
    mut commands: Commands,
    rsd: Res<SummaryData>,
    ui_assets: Res<SummaryAssets>,
    textures: Res<SummaryBlueprintTextures>,
    mut floor_state: ResMut<SummaryFloorState>,
    mut q_img: Query<(&mut ImageNode, &mut Node), With<SummaryBlueprintImage>>,
    q_pins_container: Query<(Entity, Option<&Children>), With<SummaryBlueprintPinsContainer>>,
    mut q_pills: Query<(&SummaryFloorButton, &mut BackgroundColor, &mut BorderColor)>,
) {
    let Some(selected) = floor_state.selected_floor else {
        return;
    };
    if floor_state.rendered_floor == Some(selected) {
        return;
    }
    floor_state.rendered_floor = Some(selected);

    for (btn, mut bg, mut border) in &mut q_pills {
        let is_active = btn.0 == selected;
        *bg = BackgroundColor(if is_active {
            COLOR_PILL_ACTIVE
        } else {
            COLOR_PILL_INACTIVE
        });
        *border = BorderColor::all(if is_active {
            COLOR_ACCENT_TEAL
        } else {
            COLOR_BORDER
        });
    }

    let floor_info = rsd.forensic.floors.iter().find(|f| f.tmx_floor == selected);
    if let Some(tex) = textures.floors.get(&selected) {
        let aspect = floor_info
            .filter(|f| f.tex_w > 0 && f.tex_h > 0)
            .map(|f| f.tex_w as f32 / f.tex_h as f32);
        for (mut img, mut node) in &mut q_img {
            img.image = tex.clone();
            node.aspect_ratio = aspect;
        }
    }

    let Some(floor_info) = floor_info else {
        return;
    };

    for (container, children) in q_pins_container.iter() {
        if let Some(children) = children {
            for child in children.iter() {
                commands.entity(child).despawn();
            }
        }
        commands.entity(container).with_children(|pins| {
            let all_pins = rsd
                .forensic
                .breach_pins
                .iter()
                .chain(rsd.forensic.haunted_object_pins.iter())
                .chain(rsd.forensic.abandoned_gear_pins.iter())
                .filter(|p| p.tmx_floor == selected);

            for pin in all_pins {
                let (glyph, color) = pin_visual(pin.kind);
                let (left_pct, top_pct) = pin_normalized_xy(floor_info, pin.x, pin.y);
                pins.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Percent(left_pct),
                        top: Val::Percent(top_pct),
                        padding: UiRect::axes(Val::Px(3.0), Val::Px(1.0)),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.03, 0.05, 0.08, 0.85)),
                    SummaryPinPulse(pin.kind),
                ))
                .with_children(|marker| {
                    marker.spawn((
                        Text::new(glyph),
                        TextFont {
                            font: ui_assets.font_victor_mono_semibold.clone(),
                            font_size: 13.0 * FONT_SCALE,
                            ..default()
                        },
                        TextColor(color),
                    ));
                });
            }
        });
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    1.0 - (1.0 - clamped).powi(3)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn update_summary_reveal(
    mut commands: Commands,
    time: Res<Time>,
    rsd: Res<SummaryData>,
    mut reveal: ResMut<SummaryRevealState>,
    mut q_header: Query<
        (&mut Transform, &mut BorderColor),
        (
            With<SummaryHeaderVerdictBadge>,
            Without<SummaryGradeBadge>,
            Without<SummaryEvidenceChip>,
            Without<SummaryLedgerRow>,
        ),
    >,
    mut q_grade: Query<
        (&mut Transform, &mut BorderColor),
        (
            With<SummaryGradeBadge>,
            Without<SummaryHeaderVerdictBadge>,
            Without<SummaryEvidenceChip>,
            Without<SummaryLedgerRow>,
        ),
    >,
    mut q_chips: Query<
        (&SummaryEvidenceChip, &mut Visibility, &mut Transform),
        (
            Without<SummaryHeaderVerdictBadge>,
            Without<SummaryGradeBadge>,
            Without<SummaryLedgerRow>,
        ),
    >,
    mut q_ledger_rows: Query<
        (&SummaryLedgerRow, &mut Visibility),
        (
            Without<SummaryEvidenceChip>,
            Without<SummaryHeaderVerdictBadge>,
            Without<SummaryGradeBadge>,
        ),
    >,
    mut q_ledger_vals: Query<(&SummaryLedgerValue, &mut Text), Without<SummaryUIType>>,
    mut q_totals: Query<(&SummaryUIType, &mut Text), Without<SummaryLedgerValue>>,
    mut q_xp_bar: Query<(&mut Node, &mut BackgroundColor), With<SummaryXpFillBar>>,
) {
    if reveal.elapsed < REVEAL_TOTAL_SECS {
        reveal.elapsed = (reveal.elapsed + time.delta_secs()).min(REVEAL_TOTAL_SECS);
    }
    let t = reveal.elapsed;

    // 1. Header Verdict Stamp (0.00s - 0.25s)
    let (_, verdict_color) = verdict_banner(&rsd);
    if !reveal.header_sfx_played {
        reveal.header_sfx_played = true;
        FlatAudio::play_ui(&mut commands, SFX_HEADER_STAMP, 0.50);
    }
    let hdr_p = ease_out_cubic(t / REVEAL_HEADER_END);
    let hdr_scale = if t < REVEAL_HEADER_END {
        1.14 - 0.14 * hdr_p
    } else {
        1.0
    };
    let hdr_glow = (1.0 - (t / 0.45).clamp(0.0, 1.0)) * 0.55;
    let hdr_border = mix_color_with_white(verdict_color, hdr_glow);
    for (mut tr, mut border) in &mut q_header {
        tr.scale = Vec3::splat(hdr_scale);
        *border = BorderColor::all(hdr_border);
    }

    // 2. Evidence Audit Chips (0.25s+, ~0.11s stagger)
    let mut visible_chips = 0usize;
    for (chip, mut vis, mut tr) in &mut q_chips {
        let start = REVEAL_CHIP_START + chip.0 as f32 * REVEAL_CHIP_STAGGER;
        if t >= start {
            visible_chips = visible_chips.max(chip.0 + 1);
            *vis = Visibility::Inherited;
            let p = ease_out_cubic((t - start) / 0.14);
            tr.scale = Vec3::splat(0.84 + 0.16 * p);
        } else {
            *vis = Visibility::Hidden;
        }
    }
    if visible_chips > reveal.chips_sfx_count && !reveal.skipped {
        reveal.chips_sfx_count = visible_chips;
        FlatAudio::play_ui(&mut commands, SFX_CHIP_POP, 0.32);
    }

    // 3. Ledger Rows & Rolling Amounts (0.45s+, ~0.16s stagger)
    let mut visible_rows = 0usize;
    for (row, mut vis) in &mut q_ledger_rows {
        let start = REVEAL_LEDGER_START + row.order as f32 * REVEAL_LEDGER_STAGGER;
        if t >= start {
            visible_rows = visible_rows.max(row.order + 1);
            *vis = Visibility::Inherited;
        } else {
            *vis = Visibility::Hidden;
        }
    }
    if visible_rows > reveal.ledger_sfx_count && !reveal.skipped {
        reveal.ledger_sfx_count = visible_rows;
        FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.28);
    }
    for (val, mut text) in &mut q_ledger_vals {
        let start = REVEAL_LEDGER_START + val.order as f32 * REVEAL_LEDGER_STAGGER;
        let p = ease_out_cubic((t - start) / REVEAL_LEDGER_ROLL);
        let rolled = if t >= REVEAL_SKIP_THRESHOLD {
            val.target_amount
        } else {
            (val.target_amount as f32 * p).round() as i64
        };
        text.0 = if val.signed {
            format_signed_dollars(rolled)
        } else {
            format!("${}", format_commas(rolled))
        };
    }

    // 4. Net Payout & New Bank Balance Roll (1.20s - 1.85s)
    let net_target = rsd.take_home_bank_payout;
    let totals_p =
        ease_out_cubic((t - REVEAL_TOTALS_START) / (REVEAL_TOTALS_END - REVEAL_TOTALS_START));
    let shown_net = if t >= REVEAL_TOTALS_END {
        net_target
    } else if t < REVEAL_TOTALS_START {
        0
    } else {
        (net_target as f32 * totals_p).round() as i64
    };
    let shown_bank = if t >= REVEAL_TOTALS_END {
        rsd.final_bank_total
    } else if t < REVEAL_TOTALS_START {
        0
    } else {
        (rsd.final_bank_total as f32 * totals_p).round() as i64
    };
    for (sui, mut text) in &mut q_totals {
        match sui {
            SummaryUIType::NetChange => {
                text.0 = format_signed_dollars(shown_net);
            }
            SummaryUIType::FinalBankTotal => {
                text.0 = format!("${}", format_commas(shown_bank));
            }
            _ => {}
        }
    }
    if t >= REVEAL_TOTALS_END && !reveal.totals_sfx_played {
        reveal.totals_sfx_played = true;
        if net_target >= 0 {
            FlatAudio::play_ui(&mut commands, SFX_PROFIT, 0.50);
        } else {
            FlatAudio::play_ui(&mut commands, SFX_LOSS, 0.45);
        }
    }

    // 5. XP Progress Bar Smooth Fill (1.35s - 1.95s)
    let progress = if rsd.player_level_progress_after.is_finite() {
        rsd.player_level_progress_after
    } else {
        0.0
    };
    let level_pct = (progress.clamp(0.0, 1.0) * 100.0).round();
    let xp_p = ease_out_cubic((t - REVEAL_XP_START) / (REVEAL_XP_END - REVEAL_XP_START));
    let shimmer = if (REVEAL_XP_START..REVEAL_XP_END).contains(&t) {
        0.30 * (1.0 - xp_p)
    } else {
        0.0
    };
    let xp_color = mix_color_with_white(COLOR_ACCENT_TEAL, shimmer);
    for (mut node, mut bg) in &mut q_xp_bar {
        node.width = Val::Percent(level_pct * xp_p);
        *bg = BackgroundColor(xp_color);
    }

    // 6. Grade Stamp Slam (1.75s - 2.15s)
    let grade_color = rsd.grade_achieved.color();
    let grade_p =
        ease_out_cubic((t - REVEAL_GRADE_START) / (REVEAL_GRADE_END - REVEAL_GRADE_START));
    let grade_scale = if t < REVEAL_GRADE_START {
        0.01
    } else if t < REVEAL_GRADE_END {
        1.28 - 0.28 * grade_p
    } else {
        1.0
    };
    let grade_glow = if (REVEAL_GRADE_START..REVEAL_TOTAL_SECS).contains(&t) {
        (1.0 - grade_p) * 0.65
    } else {
        0.0
    };
    for (mut tr, mut border) in &mut q_grade {
        tr.scale = Vec3::splat(grade_scale);
        *border = BorderColor::all(mix_color_with_white(grade_color, grade_glow));
    }
    if t >= REVEAL_GRADE_START && !reveal.grade_sfx_played {
        reveal.grade_sfx_played = true;
        match rsd.grade_achieved {
            Grade::A => FlatAudio::play_ui(&mut commands, SFX_PROFIT, 0.55),
            _ => FlatAudio::play_ui(&mut commands, SFX_CLICK, 0.42),
        }
    }
}

fn mix_color_with_white(color: Color, amount: f32) -> Color {
    let a = amount.clamp(0.0, 1.0);
    let s = color.to_srgba();
    Color::srgba(
        s.red + (1.0 - s.red) * a,
        s.green + (1.0 - s.green) * a,
        s.blue + (1.0 - s.blue) * a,
        s.alpha,
    )
}

pub(crate) fn pulse_forensic_pins(
    time: Res<Time>,
    mut q_pins: Query<(&SummaryPinPulse, &mut Transform)>,
) {
    let t = time.elapsed_secs();
    for (pin, mut tr) in &mut q_pins {
        match pin.0 {
            ForensicPinKind::TrueBreach | ForensicPinKind::AbandonedGear => {
                let s = 1.0 + 0.14 * (t * 3.8).sin();
                tr.scale = Vec3::splat(s);
            }
            _ => {
                tr.scale = Vec3::ONE;
            }
        }
    }
}

pub(crate) fn update_ui(
    mut qui: Query<(&SummaryUIType, &mut Text)>,
    mut q_xp_bar: Query<&mut Node, With<SummaryXpFillBar>>,
    rsd: Res<SummaryData>,
    reveal: Option<Res<SummaryRevealState>>,
    maps: Option<Res<Maps>>,
) {
    let reveal_active = reveal
        .as_deref()
        .is_some_and(|r| r.elapsed < REVEAL_TOTAL_SECS);
    let progress = if rsd.player_level_progress_after.is_finite() {
        rsd.player_level_progress_after
    } else {
        0.0
    };
    let level_pct = (progress.clamp(0.0, 1.0) * 100.0).round() as u32;
    if !reveal_active {
        for mut node in &mut q_xp_bar {
            node.width = Val::Percent(level_pct as f32);
        }
    }

    for (sui, mut text) in &mut qui {
        match &sui {
            SummaryUIType::GhostList => {
                text.0 = format!(
                    "Ghost: {}",
                    rsd.ghost_types
                        .iter()
                        .map(|x: &GhostType| x.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            SummaryUIType::TimeTaken => {
                text.0 = format!("Time taken: {}", format_time(rsd.time_taken_secs));
            }
            SummaryUIType::AvgSanity => {
                text.0 = format!("Average Sanity: {:.1}%", rsd.average_sanity);
            }
            SummaryUIType::GhostUnhaunted => {
                text.0 = format!(
                    "Ghosts unhaunted: {}/{}",
                    rsd.ghosts_unhaunted,
                    rsd.ghost_types.len()
                );
            }
            SummaryUIType::MapMissionName => {
                let map_name = maps
                    .as_deref()
                    .and_then(|m| m.maps.iter().find(|entry| entry.path == rsd.map_path))
                    .map_or("Unknown Map", |m| &m.name);
                text.0 = format!("Map: {map_name}");
            }
            SummaryUIType::DifficultyName => {
                text.0 = format!("Difficulty: {}", rsd.difficulty.0.difficulty_name());
            }
            SummaryUIType::PlayersAlive => {
                text.0 = format!("Players Alive: {}/{}", rsd.alive_count, rsd.player_count);
            }
            SummaryUIType::FinalScore => {
                text.0 = format!(
                    "Final Score: {} x {:.1} = {}",
                    rsd.base_score, rsd.difficulty_multiplier, rsd.animated_final_score
                );
            }
            SummaryUIType::GradeAchieved => {
                text.0 = format!("Grade Achieved: {}", rsd.grade_achieved);
            }
            SummaryUIType::XpLevelLabel => {
                text.0 = format!("Lv. {} ({}%)", rsd.player_level_after.max(1), level_pct);
            }
            SummaryUIType::DepositStashed | SummaryUIType::DepositReturned => {}
            SummaryUIType::NetChange => {
                if !reveal_active {
                    let net_change = rsd.take_home_bank_payout;
                    text.0 = format_signed_dollars(net_change);
                }
            }
            SummaryUIType::FinalBankTotal => {
                if !reveal_active {
                    text.0 = format!("${}", format_commas(rsd.final_bank_total));
                }
            }
        }
    }
}

pub(crate) fn update_score(
    mut sd: ResMut<SummaryData>,
    app_state: Res<State<UIContextState>>,
    evaluator: Option<Res<ActiveMissionEvaluator>>,
) {
    if *app_state != UIContextState::Summary {
        return;
    }
    if sd.local_player_died || (sd.player_count > 0 && sd.alive_count == 0) {
        sd.animated_final_score = 0;
        return;
    }
    let Some(evaluator) = evaluator else {
        return;
    };
    let desired_score = sd.calculate_score(evaluator.0.as_ref());
    let max_delta = desired_score - sd.animated_final_score;
    let delta = (max_delta / 200).max(10).min(max_delta);
    sd.animated_final_score += delta;
}

pub(crate) fn store_mission_id(
    mut sd: ResMut<SummaryData>,
    board_topology: Option<Res<BoardTopology>>,
) {
    if sd.map_path.is_empty() {
        if let Some(bd) = board_topology {
            sd.map_path = bd.map_path.clone();
        } else {
            warn!("No board data available to set mission ID");
        }
    }
}

pub(crate) fn record_death_to_summary(
    mut ev_death: MessageReader<PlayerDiedEvent>,
    mut summary_data: ResMut<SummaryData>,
    local_player: Option<Res<LocalPlayer>>,
    q_players: Query<&PlayerSprite>,
    board_topology: Option<Res<BoardTopology>>,
) {
    let Some(local_player) = local_player else {
        return;
    };
    for ev in ev_death.read() {
        let is_local_death = q_players
            .iter()
            .any(|p| p.network_id == ev.id && p.id == local_player.uuid);

        if is_local_death {
            if let Some(ref bt) = board_topology {
                summary_data.map_path = bt.map_path.clone();
            }
            summary_data.local_player_died = true;
            summary_data.grade_achieved = Grade::NA;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uninvestigation_core::evidence::Evidence;
    use unmission_core::summary::{ForensicEvidenceEntry, SummaryLineItem};

    fn dummy_assets() -> SummaryAssets {
        SummaryAssets {
            font_chakra_semibold: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_mono: Handle::default(),
            font_victor_mono_semibold: Handle::default(),
        }
    }

    #[test]
    fn sweep_hides_and_strips_remote_world_sprites_and_silences_arena_camera() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);

        let local_sprite = app
            .world_mut()
            .spawn((GameSprite, Sprite::default(), Visibility::Visible))
            .id();
        let remote_door = app
            .world_mut()
            .spawn((
                GameSprite,
                Remote,
                Sprite::default(),
                Mesh2d::default(),
                Visibility::Visible,
            ))
            .id();
        let remote_tile = app
            .world_mut()
            .spawn((
                MapTileSprite,
                Remote,
                Mesh2d::default(),
                Visibility::Visible,
            ))
            .id();
        let arena_cam = app
            .world_mut()
            .spawn((Camera2d, Camera::default(), GCameraArena))
            .id();

        app.add_systems(Update, sweep_lingering_world_visuals);
        app.update();

        // Local GameSprite must be despawned.
        assert!(app.world().get_entity(local_sprite).is_err());

        // Remote GameSprite & MapTileSprite must be Hidden with Sprite & Mesh2d stripped.
        assert_eq!(
            app.world().get::<Visibility>(remote_door),
            Some(&Visibility::Hidden)
        );
        assert!(app.world().get::<Sprite>(remote_door).is_none());
        assert!(app.world().get::<Mesh2d>(remote_door).is_none());

        assert_eq!(
            app.world().get::<Visibility>(remote_tile),
            Some(&Visibility::Hidden)
        );
        assert!(app.world().get::<Mesh2d>(remote_tile).is_none());

        // Lingering local arena camera must be despawned.
        assert!(app.world().get_entity(arena_cam).is_err());
    }

    #[test]
    fn summary_camera_is_isolated_on_layer_31_with_dark_clear_color() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_systems(Update, setup);
        app.update();

        let mut q = app
            .world_mut()
            .query_filtered::<(&Camera, &RenderLayers, Has<IsDefaultUiCamera>), With<SCamera>>();
        let (cam, layers, is_default_ui) = q.single(app.world()).expect("SCamera must exist");
        assert!(is_default_ui);
        assert_eq!(*layers, RenderLayers::layer(SUMMARY_CAMERA_LAYER));
        assert!(matches!(cam.clear_color, ClearColorConfig::Custom(_)));
    }

    #[test]
    fn summary_ui_is_opaque_full_bleed_and_preserves_perception_prefixes() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(dummy_assets());
        app.init_resource::<SummaryFloorState>();
        app.init_resource::<SummaryBlueprintTextures>();

        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.ghosts_unhaunted = 1;
        sd.mission_successful = true;
        sd.grade_achieved = Grade::A;
        sd.base_score = 1420;
        sd.difficulty_multiplier = 1.5;
        sd.animated_final_score = 2130;
        sd.money_earned = 321;
        sd.deposit_originally_held = 737;
        sd.deposit_returned_to_bank = 737;
        sd.final_bank_total = 1454;
        sd.ledger_items.push(SummaryLineItem {
            label: "Haunting Expelled (1/1)".to_string(),
            amount: 384,
            category: SummaryLineCategory::Objective,
        });
        sd.forensic.evidence_audit.push(ForensicEvidenceEntry {
            evidence: Evidence::FreezingTemp,
            status: ForensicEvidenceStatus::Confirmed,
        });
        app.insert_resource(sd);

        app.add_systems(Update, setup_ui);
        app.update();

        // Verify opaque backdrop + ZIndex(500)
        let mut q_root = app
            .world_mut()
            .query_filtered::<(&BackgroundColor, &ZIndex), With<SummaryUI>>();
        let (bg, z) = q_root
            .single(app.world())
            .expect("SummaryUI root must exist");
        assert_eq!(z.0, 500);
        assert!((bg.0.alpha() - 1.0).abs() < f32::EPSILON);

        // Verify SummaryPerception compatibility prefixes
        let mut q_texts = app.world_mut().query::<&Text>();
        let texts: Vec<String> = q_texts.iter(app.world()).map(|t| t.0.clone()).collect();
        assert!(texts.iter().any(|t| t.starts_with("Ghost:")));
        assert!(texts.iter().any(|t| t.starts_with("Ghosts unhaunted:")));
        assert!(texts.iter().any(|t| t.starts_with("Grade Achieved:")));
        assert!(texts.iter().any(|t| t.starts_with("Final Score:")));
    }

    #[test]
    fn afk_timer_resets_on_mouse_move() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<ButtonInput<KeyCode>>();
        app.add_message::<CursorMoved>();
        app.add_message::<MouseMotion>();
        app.add_message::<MouseButtonInput>();
        app.add_message::<MouseWheel>();
        app.init_resource::<NextState<UIContextState>>();
        app.insert_resource(SummaryAfkTimer(Timer::from_seconds(
            SUMMARY_AFK_SECS,
            TimerMode::Once,
        )));
        app.add_systems(Update, afk_timeout);

        // Simulate 10s elapsed, then a CursorMoved event
        app.world_mut()
            .resource_mut::<SummaryAfkTimer>()
            .0
            .tick(std::time::Duration::from_secs(10));
        assert!(app.world().resource::<SummaryAfkTimer>().0.elapsed_secs() >= 10.0);

        app.world_mut().write_message(CursorMoved {
            window: Entity::PLACEHOLDER,
            position: Vec2::new(100.0, 200.0),
            delta: Some(Vec2::new(5.0, 0.0)),
        });
        app.update();

        assert!(
            app.world().resource::<SummaryAfkTimer>().0.elapsed_secs() < 1.0,
            "AFK timer must reset on mouse movement"
        );
    }

    #[test]
    fn afk_timer_resets_on_wheel_and_motion() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<ButtonInput<KeyCode>>();
        app.add_message::<CursorMoved>();
        app.add_message::<MouseMotion>();
        app.add_message::<MouseButtonInput>();
        app.add_message::<MouseWheel>();
        app.init_resource::<NextState<UIContextState>>();
        app.insert_resource(SummaryAfkTimer(Timer::from_seconds(
            SUMMARY_AFK_SECS,
            TimerMode::Once,
        )));
        app.add_systems(Update, afk_timeout);

        app.world_mut()
            .resource_mut::<SummaryAfkTimer>()
            .0
            .tick(std::time::Duration::from_secs(20));
        app.world_mut().write_message(MouseMotion {
            delta: Vec2::new(3.0, -2.0),
        });
        app.update();
        assert!(app.world().resource::<SummaryAfkTimer>().0.elapsed_secs() < 1.0);

        app.world_mut()
            .resource_mut::<SummaryAfkTimer>()
            .0
            .tick(std::time::Duration::from_secs(20));
        app.world_mut().write_message(MouseWheel {
            unit: bevy::input::mouse::MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            window: Entity::PLACEHOLDER,
        });
        app.update();
        assert!(app.world().resource::<SummaryAfkTimer>().0.elapsed_secs() < 1.0);
    }

    #[test]
    fn gear_kind_names_are_human_readable() {
        use ungear_core::types::gear::kind::GearKind;
        assert_eq!(
            human_gear_kind_name(GearKind::MotionSensor),
            "Motion Sensor"
        );
        assert_eq!(human_gear_kind_name(GearKind::QuartzStone), "Quartz Stone");
        assert_eq!(human_gear_kind_name(GearKind::EMFMeter), "EMF Meter");
        assert_eq!(human_gear_kind_name(GearKind::UVTorch), "UV Torch");
        assert_eq!(human_gear_kind_name(GearKind::Photocam), "Photo Camera");
        assert_eq!(human_gear_kind_name(GearKind::Videocam), "Video Camera");
        assert_eq!(
            human_gear_kind_name(GearKind::RepellentFlask),
            "Repellent Flask"
        );
        let bucket =
            format_gear_receipt_bucket(&[(GearKind::MotionSensor, 2), (GearKind::QuartzStone, 1)]);
        assert_eq!(bucket, "2x Motion Sensor, 1x Quartz Stone");
    }

    #[test]
    fn reveal_state_skips_cleanly_on_first_enter_and_exits_on_second() {
        let mut reveal = SummaryRevealState::default();
        assert!(!reveal.is_complete());
        reveal.skip();
        assert!(reveal.is_complete());
        assert!(reveal.skipped);
        assert!(reveal.header_sfx_played);
        assert!(reveal.totals_sfx_played);
        assert!(reveal.grade_sfx_played);
        assert_eq!(reveal.elapsed, REVEAL_TOTAL_SECS);
    }

    #[test]
    fn replay_button_blocked_during_concluding_grace_and_enabled_in_lobby() {
        use unprofile_core::profile::PlayerProfileData;
        use unprofile_core::store::PlayerProfileStore;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.init_state::<UIContextState>();
        app.insert_resource(SessionOrigin::Campaign);

        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 1000;
        app.insert_resource(PlayerProfileStore::in_memory(profile));

        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.map_path = "maps/test.tmx".to_string();
        sd.required_deposit = 200;
        sd.final_bank_total = 1000;
        app.insert_resource(sd);

        let leader_id = "11111111-1111-1111-1111-111111111111".parse().unwrap();
        app.insert_resource(LocalPlayer::new(leader_id));
        let phase_entity = app
            .world_mut()
            .spawn((
                LobbyInfo {
                    leader_uuid: Some(leader_id),
                    ..default()
                },
                ServerGamePhase::Concluding,
            ))
            .id();
        let btn_entity = app
            .world_mut()
            .spawn((
                Button,
                Interaction::Pressed,
                BackgroundColor(COLOR_CARD_SUB),
                BorderColor::all(COLOR_BORDER),
                SummaryReplayButton,
            ))
            .with_children(|p| {
                p.spawn((
                    Text::new("Replay Contract (Finalizing...)"),
                    TextColor(COLOR_TEXT_MUTED),
                    SummaryReplayLabel,
                ));
            })
            .id();

        app.add_systems(
            Update,
            (sync_replay_button_state, handle_replay_button).chain(),
        );
        app.update();

        // During Concluding: deposit NOT deducted, state NOT transitioned to MissionLoading.
        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            1000
        );
        assert_ne!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::MissionLoading
        );

        // Transition server phase to Lobby, then press again -> must work now.
        *app.world_mut()
            .get_mut::<ServerGamePhase>(phase_entity)
            .unwrap() = ServerGamePhase::Lobby;
        *app.world_mut().get_mut::<Interaction>(btn_entity).unwrap() = Interaction::None;
        app.update();

        let mut q_lbl = app
            .world_mut()
            .query_filtered::<&Text, With<SummaryReplayLabel>>();
        assert_eq!(q_lbl.single(app.world()).unwrap().0, "Replay Contract");

        *app.world_mut().get_mut::<Interaction>(btn_entity).unwrap() = Interaction::Pressed;
        app.update();
        app.update();

        // Spec 19: Replay routes to LoadoutStaging without deducting deposit early.
        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            1000
        );
        assert_eq!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::LoadoutStaging
        );
    }

    #[test]
    fn replay_button_requires_leader_in_multiplayer() {
        use unprofile_core::profile::PlayerProfileData;
        use unprofile_core::store::PlayerProfileStore;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.init_state::<UIContextState>();
        app.insert_resource(SessionOrigin::MultiplayerLobby);

        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 1000;
        app.insert_resource(PlayerProfileStore::in_memory(profile));

        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.map_path = "maps/test.tmx".to_string();
        sd.required_deposit = 200;
        app.insert_resource(sd);

        let local_id = "11111111-1111-1111-1111-111111111111".parse().unwrap();
        let other_leader = "22222222-2222-2222-2222-222222222222".parse().unwrap();
        app.insert_resource(LocalPlayer::new(local_id));
        let lobby_ent = app
            .world_mut()
            .spawn((
                LobbyInfo {
                    leader_uuid: Some(other_leader),
                    ..default()
                },
                ServerGamePhase::Lobby,
            ))
            .id();
        let btn_ent = app
            .world_mut()
            .spawn((
                Button,
                Interaction::Pressed,
                BackgroundColor(COLOR_CARD_SUB),
                BorderColor::all(COLOR_BORDER),
                SummaryReplayButton,
            ))
            .id();

        app.add_systems(Update, handle_replay_button);
        app.update();

        // Non-leader in MP must be rejected even in ServerGamePhase::Lobby.
        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            1000
        );
        assert_ne!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::MissionLoading
        );

        // Promote local player to leader and re-press -> allowed.
        app.world_mut()
            .get_mut::<LobbyInfo>(lobby_ent)
            .unwrap()
            .leader_uuid = Some(local_id);
        *app.world_mut().get_mut::<Interaction>(btn_ent).unwrap() = Interaction::None;
        app.update();
        *app.world_mut().get_mut::<Interaction>(btn_ent).unwrap() = Interaction::Pressed;
        app.update();
        app.update();

        // Spec 19: Multiplayer leader replay routes to Lobby (not immediate MissionLoading)
        // and does not deduct deposit before staging.
        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            1000
        );
        assert_eq!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::Lobby
        );
    }

    #[test]
    fn can_afford_replay_uses_final_bank_total_instead_of_stale_profile_bank() {
        use unprofile_core::profile::PlayerProfileData;
        use unprofile_core::store::PlayerProfileStore;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(dummy_assets());
        app.init_resource::<SummaryFloorState>();
        app.init_resource::<SummaryBlueprintTextures>();
        app.insert_resource(SessionOrigin::Campaign);

        // Stale pre-payout profile bank is below the required deposit, while
        // rsd.final_bank_total reflects the post-mission payout.
        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 50;
        app.insert_resource(PlayerProfileStore::in_memory(profile));

        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.map_path = "maps/test.tmx".to_string();
        sd.required_deposit = 300;
        sd.insurer_risk_tier = 0;
        sd.final_bank_total = 500;
        app.insert_resource(sd);

        app.add_systems(Update, setup_ui);
        app.update();

        let mut q_replay = app
            .world_mut()
            .query_filtered::<Entity, With<SummaryReplayButton>>();
        assert_eq!(
            q_replay.iter(app.world()).count(),
            1,
            "Replay button must appear when final_bank_total covers deposit despite stale profile.bank"
        );
    }

    #[test]
    fn r3_identical_receipt_after_reentry_still_renders_card() {
        let mut app = App::new();
        app.insert_resource(SummaryAssets {
            font_chakra_semibold: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_mono: Handle::default(),
            font_victor_mono_semibold: Handle::default(),
        });
        let receipt = unmission_core::summary::SummaryGearReceipt {
            outcome: Some(ungear_core::catalog::MissionGearOutcome::Win),
            returned: vec![(ungear_core::types::gear::kind::GearKind::Thermometer, 1)],
            consumed: vec![],
            lost: vec![],
            loaners_used: vec![],
            other_players_lost_count: 0,
        };
        // Simulate stale LastRenderedGearReceipt left over from Mission 1.
        app.insert_resource(LastRenderedGearReceipt(Some(receipt.clone())));
        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.gear_receipt = receipt;
        app.insert_resource(sd);

        let container = app
            .world_mut()
            .spawn((
                Node {
                    display: Display::None,
                    ..default()
                },
                SummaryGearReceiptContainer,
            ))
            .id();

        app.add_systems(
            Update,
            (reset_last_gear_receipt, sync_gear_receipt_card).chain(),
        );
        app.update();

        assert_eq!(
            app.world().get::<Node>(container).unwrap().display,
            Display::Flex
        );
        assert!(app.world().get::<Children>(container).is_some());
    }

    fn collect_all_ui_texts(world: &mut World) -> Vec<String> {
        let mut q = world.query::<&Text>();
        q.iter(world).map(|t| t.0.clone()).collect()
    }

    fn run_summary_setup_world(sd: SummaryData) -> World {
        let mut app = App::new();
        app.insert_resource(SummaryAssets {
            font_chakra_semibold: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_mono: Handle::default(),
            font_victor_mono_semibold: Handle::default(),
        });
        app.insert_resource(sd);
        app.init_resource::<SummaryFloorState>();
        app.init_resource::<SummaryBlueprintTextures>();
        app.add_systems(Startup, setup_ui);
        app.update();
        std::mem::take(app.world_mut())
    }

    fn run_summary_setup(sd: SummaryData) -> Vec<String> {
        let mut world = run_summary_setup_world(sd);
        collect_all_ui_texts(&mut world)
    }

    fn row_value_for_label(world: &mut World, target_label: &str) -> Option<String> {
        let mut q = world.query::<&Children>();
        let children_lists: Vec<Vec<Entity>> = q.iter(world).map(|c| c.iter().collect()).collect();
        for kids in children_lists {
            if kids.len() == 2
                && let (Some(l), Some(v)) = (world.get::<Text>(kids[0]), world.get::<Text>(kids[1]))
                && l.0 == target_label
            {
                return Some(v.0.clone());
            }
        }
        None
    }

    #[test]
    fn summary_win_renders_authoritative_withholding_without_duplicates() {
        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.mission_successful = true;
        sd.player_count = 1;
        sd.alive_count = 1;
        sd.money_earned = 320;
        sd.take_home_bank_payout = 320;
        sd.insurance_reserve_withheld = 80;
        sd.new_insurance_reserve = 500;
        sd.max_insurance_reserve = 500;
        sd.final_bank_total = 1320;
        sd.ledger_items.push(SummaryLineItem {
            label: "Insurance Reserve (20%)".to_string(),
            amount: -80,
            category: SummaryLineCategory::Insurance,
        });

        let texts = run_summary_setup(sd);
        assert!(texts.iter().any(|t| t == "INSURANCE RESERVE"));
        assert!(!texts.iter().any(|t| t.contains("SPEC 25")));
        assert!(!texts.iter().any(|t| t.contains("MAXED")));
        assert_eq!(
            texts
                .iter()
                .filter(|t| t.as_str() == "Insurance Reserve (20%)")
                .count(),
            1
        );
        assert!(texts.iter().any(|t| t == "-$80"));
        assert!(texts.iter().any(|t| t == "+$320"));
        assert!(texts.iter().any(|t| t == "$500 / $500"));
    }

    #[test]
    fn summary_survived_abort_overflow_renders_capped_claim() {
        let mut sd = SummaryData::new(vec![GhostType::BeanSidhe], CurrentDifficulty::default());
        sd.mission_successful = false;
        sd.local_player_died = false;
        sd.player_count = 1;
        sd.alive_count = 1;
        sd.claimed_from_reserve = 120;
        sd.new_insurance_reserve = 0;
        sd.max_insurance_reserve = 500;
        sd.take_home_bank_payout = 0;
        sd.ledger_items.push(SummaryLineItem {
            label: "Emergency Overages".to_string(),
            amount: -450,
            category: SummaryLineCategory::EmergencyBill,
        });

        let mut world = run_summary_setup_world(sd);
        let texts = collect_all_ui_texts(&mut world);
        assert!(texts.iter().any(|t| t == "INSURANCE RESERVE CLAIM"));
        assert_eq!(
            row_value_for_label(&mut world, "Claimed From Insurance Reserve").as_deref(),
            Some("-$120")
        );
        assert_eq!(
            row_value_for_label(&mut world, "Remaining Insurance Reserve").as_deref(),
            Some("$0 / $500")
        );
    }
}
