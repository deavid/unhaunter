use crate::assets::SummaryAssets;
use crate::components::{
    SCamera, SummaryBlueprintImage, SummaryBlueprintPinsContainer, SummaryContinueButton,
    SummaryContinueLabel, SummaryFloorButton, SummaryReplayButton, SummaryReplayLabel, SummaryUI,
    SummaryUIType, SummaryXpFillBar,
};
use crate::forensic::{SummaryBlueprintTextures, SummaryFloorState};
use bevy::{
    camera::{ClearColorConfig, visibility::RenderLayers},
    input::mouse::MouseButtonInput,
    prelude::*,
    ui::IsDefaultUiCamera,
};
use bevy_persistent::Persistent;
use bevy_replicon::prelude::Remote;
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
use unprofile_core::profile::PlayerProfileData;
use unrender_std::custom_material1::CustomMaterial1;
use unreplicon_core::components::{LobbyInfo, ServerGamePhase};
use unreplicon_core::messages::{RequestSelectDifficulty, RequestSelectMap, RequestStartMission};
use unreplicon_core::resources::{LocalPlayer, MissionAutoJoinArmed, SessionOrigin};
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
pub(crate) const SUMMARY_AFK_SECS: f32 = 30.0;

#[derive(Resource)]
pub(crate) struct SummaryAfkTimer(pub Timer);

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
) {
    if *app_state.get() != UIContextState::Summary {
        return;
    }
    if keyboard_input.just_pressed(KeyCode::Escape)
        || keyboard_input.just_pressed(KeyCode::NumpadEnter)
        || keyboard_input.just_pressed(KeyCode::Enter)
    {
        app_next_state.set(continue_destination(session_origin.as_deref()));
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

pub(crate) fn afk_timeout(
    mut timer: ResMut<SummaryAfkTimer>,
    keyboard_input: Res<ButtonInput<KeyCode>>,
    mut ev_cursor: MessageReader<CursorMoved>,
    mut ev_mouse_btn: MessageReader<MouseButtonInput>,
    session_origin: Option<Res<SessionOrigin>>,
    mut app_next_state: ResMut<NextState<UIContextState>>,
    mut q_continue_label: Query<&mut Text, With<SummaryContinueLabel>>,
    time: Res<Time>,
) {
    let any_key = keyboard_input.get_just_pressed().next().is_some();
    let any_mouse_move = ev_cursor.read().next().is_some();
    let any_mouse_click = ev_mouse_btn.read().next().is_some();

    if any_key || any_mouse_move || any_mouse_click {
        timer.0.reset();
    } else {
        timer.0.tick(time.delta());
    }

    let remaining = timer.0.remaining_secs().ceil().max(0.0) as u32;
    for mut text in &mut q_continue_label {
        text.0 = format!("Continue ->  [Enter / Esc] ({remaining}s)");
    }

    if timer.0.is_finished() {
        app_next_state.set(continue_destination(session_origin.as_deref()));
    }
}

pub(crate) fn handle_continue_button(
    mut q_btn: Query<
        (&Interaction, &mut BackgroundColor),
        (Changed<Interaction>, With<SummaryContinueButton>),
    >,
    session_origin: Option<Res<SessionOrigin>>,
    mut app_next_state: ResMut<NextState<UIContextState>>,
) {
    for (interaction, mut bg) in &mut q_btn {
        match *interaction {
            Interaction::Pressed => {
                app_next_state.set(continue_destination(session_origin.as_deref()));
            }
            Interaction::Hovered => {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_replay_button(
    mut q_btn: Query<
        (&Interaction, &mut BackgroundColor),
        (Changed<Interaction>, With<SummaryReplayButton>),
    >,
    sd: Res<SummaryData>,
    time: Res<Time>,
    q_phase: Query<&ServerGamePhase>,
    q_lobby: Query<&LobbyInfo>,
    session_origin: Option<Res<SessionOrigin>>,
    local_player: Option<Res<LocalPlayer>>,
    mut player_profile: Option<ResMut<Persistent<PlayerProfileData>>>,
    mut auto_join: Option<ResMut<MissionAutoJoinArmed>>,
    mut select_difficulty: MessageWriter<RequestSelectDifficulty>,
    mut select_map: MessageWriter<RequestSelectMap>,
    mut start_mission: MessageWriter<RequestStartMission>,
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
                if sd.map_path.is_empty() {
                    continue;
                }
                if let Some(ref mut profile) = player_profile {
                    let effective_deposit = profile
                        .progression
                        .effective_required_deposit(sd.required_deposit);
                    if let Err(err) = profile.progression.update_deposit(effective_deposit) {
                        warn!("Replay Contract blocked: {}", err);
                        continue;
                    }
                    if let Err(e) = profile.persist() {
                        warn!("Failed to persist PlayerProfileData for replay: {:?}", e);
                    }
                }
                let map_seed = time.elapsed().as_nanos() as u64 ^ 0x9e37_79b9_7f4a_7c15;
                select_difficulty.write(RequestSelectDifficulty {
                    difficulty_id: sd.difficulty.0.to_string(),
                });
                select_map.write(RequestSelectMap {
                    map_filepath: sd.map_path.clone(),
                });
                start_mission.write(RequestStartMission { map_seed });
                if let Some(ref mut armed) = auto_join {
                    armed.0 = true;
                }
                app_next_state.set(UIContextState::MissionLoading);
            }
            Interaction::Hovered => {
                *bg = BackgroundColor(COLOR_BTN_SECONDARY_HOVER);
            }
            Interaction::None => {
                *bg = BackgroundColor(COLOR_BTN_SECONDARY);
            }
        }
    }
}

pub(crate) fn handle_floor_pill_clicks(
    q_btns: Query<(&Interaction, &SummaryFloorButton), Changed<Interaction>>,
    mut floor_state: ResMut<SummaryFloorState>,
) {
    for (interaction, btn) in q_btns.iter() {
        if *interaction == Interaction::Pressed {
            floor_state.selected_floor = Some(btn.0);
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
    player_profile: Option<Res<Persistent<PlayerProfileData>>>,
    floor_state: Res<SummaryFloorState>,
    textures: Res<SummaryBlueprintTextures>,
) {
    let (verdict_text, verdict_color) = verdict_banner(&rsd);
    let map_name = maps
        .as_deref()
        .and_then(|m| m.maps.iter().find(|entry| entry.path == rsd.map_path))
        .map_or("Unknown Contract Site", |m| m.name.as_str());

    let net_change = rsd.money_earned + rsd.deposit_returned_to_bank - rsd.deposit_originally_held;
    let role_allowed = can_role_replay(
        session_origin.as_deref(),
        local_player.as_deref(),
        q_lobby.iter().next(),
    );
    let is_lobby_phase = q_phase.iter().any(|p| *p == ServerGamePhase::Lobby);
    let can_afford_replay = player_profile.as_deref().is_none_or(|_| {
        let needed = uncareer_core::economy::effective_required_deposit(
            rsd.required_deposit,
            rsd.insurer_risk_tier,
        );
        rsd.final_bank_total >= needed
    });

    let active_floor_num = floor_state
        .selected_floor
        .or_else(|| rsd.forensic.floors.first().map(|f| f.tmx_floor));

    let level_pct = (rsd.player_level_progress_after.clamp(0.0, 1.0) * 100.0).round() as u32;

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
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(14.0 * UI_SCALE),
                min_height: Val::Px(0.0),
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
                                for entry in &rsd.forensic.evidence_audit {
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
                                        &format_signed_dollars(item.amount),
                                        COLOR_EMERALD,
                                    );
                                }
                                if !any_obj {
                                    spawn_ledger_row(
                                        ledger,
                                        &ui_assets,
                                        "No objectives completed",
                                        "$0",
                                        COLOR_TEXT_MUTED,
                                    );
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
                                        &format_signed_dollars(item.amount),
                                        color,
                                    );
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
                                        &format_signed_dollars(item.amount),
                                        color,
                                    );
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

                            // Insurance / Deposit / Recoupment summary
                            spawn_ledger_section_header(ledger, &ui_assets, "INSURANCE & ESCROW");

                            spawn_tagged_ledger_row(
                                ledger,
                                &ui_assets,
                                "Deposit Stashed",
                                &format!("${}", format_commas(rsd.deposit_originally_held)),
                                COLOR_TEXT_MUTED,
                                SummaryUIType::DepositStashed,
                            );
                            spawn_tagged_ledger_row(
                                ledger,
                                &ui_assets,
                                "Deposit Returned",
                                &format!("${}", format_commas(rsd.deposit_returned_to_bank)),
                                COLOR_TEXT_PRIMARY,
                                SummaryUIType::DepositReturned,
                            );

                            for item in rsd
                                .ledger_items
                                .iter()
                                .filter(|i| i.category == SummaryLineCategory::Insurance)
                            {
                                spawn_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    &item.label,
                                    &format_signed_dollars(item.amount),
                                    COLOR_AMBER,
                                );
                            }

                            if rsd.insurer_debt_remaining > 0 || rsd.insurer_debt_added > 0 {
                                spawn_tagged_ledger_row(
                                    ledger,
                                    &ui_assets,
                                    &format!("Insurer Debt (Risk Tier {})", rsd.insurer_risk_tier),
                                    &format!("${}", format_commas(rsd.insurer_debt_remaining)),
                                    COLOR_CRIMSON,
                                    SummaryUIType::InsurerDebtStatus,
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
            // 3. FOOTER BAR — Clickable [ Replay Contract ] & [ Continue -> ]
            // =================================================================
            root.spawn(Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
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
    value: &str,
    value_color: Color,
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
                TextColor(COLOR_TEXT_PRIMARY),
            ));
            row.spawn((
                Text::new(value),
                TextFont {
                    font: ui_assets.font_victor_mono.clone(),
                    font_size: 14.0 * FONT_SCALE,
                    ..default()
                },
                TextColor(value_color),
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

pub(crate) fn update_ui(
    mut qui: Query<(&SummaryUIType, &mut Text)>,
    mut q_xp_bar: Query<&mut Node, With<SummaryXpFillBar>>,
    rsd: Res<SummaryData>,
    maps: Option<Res<Maps>>,
) {
    let level_pct = (rsd.player_level_progress_after.clamp(0.0, 1.0) * 100.0).round() as u32;
    for mut node in &mut q_xp_bar {
        node.width = Val::Percent(level_pct as f32);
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
            SummaryUIType::DepositStashed => {
                text.0 = format!("${}", format_commas(rsd.deposit_originally_held));
            }
            SummaryUIType::DepositReturned => {
                text.0 = format!("${}", format_commas(rsd.deposit_returned_to_bank));
            }
            SummaryUIType::InsurerDebtStatus => {
                text.0 = format!("${}", format_commas(rsd.insurer_debt_remaining));
            }
            SummaryUIType::NetChange => {
                let net_change =
                    rsd.money_earned + rsd.deposit_returned_to_bank - rsd.deposit_originally_held;
                text.0 = format_signed_dollars(net_change);
            }
            SummaryUIType::FinalBankTotal => {
                text.0 = format!("${}", format_commas(rsd.final_bank_total));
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
        app.add_message::<MouseButtonInput>();
        app.init_resource::<NextState<UIContextState>>();
        app.insert_resource(SummaryAfkTimer(Timer::from_seconds(30.0, TimerMode::Once)));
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
    fn replay_button_blocked_during_concluding_grace_and_enabled_in_lobby() {
        use unprofile_core::profile::PlayerProfileData;
        use unprofile_core::store::PlayerProfileStore;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.init_state::<UIContextState>();
        app.add_message::<RequestSelectDifficulty>();
        app.add_message::<RequestSelectMap>();
        app.add_message::<RequestStartMission>();
        app.insert_resource(MissionAutoJoinArmed(false));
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

        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            800
        );
        assert_eq!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::MissionLoading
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
        app.add_message::<RequestSelectDifficulty>();
        app.add_message::<RequestSelectMap>();
        app.add_message::<RequestStartMission>();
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

        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            800
        );
        assert_eq!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::MissionLoading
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
}
