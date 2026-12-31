use std::str::FromStr;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use unaudiospatial_core::components::FlatAudio;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_states_core::UIContextState;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use undifficulty_core::difficulty::Difficulty;
use undifficulty_core::difficulty_settings::DifficultySettings;
use ungear_core::assets::GearAssets;
use ungear_core::catalog::{
    DevFreeAgencyGear, gear_max_per_van, gear_price, required_evidence_tools,
};
use ungear_core::resources::spawner::GearSpawnerRegistry;
use ungear_core::types::gear::equipment::VisualKey;
use ungear_core::types::gear::kind::GearKind;
use unlobby_core::states::LobbyScreen;
use unmenu_core::assets::MenuAssets;
use unmenu_core::colors as menu_colors;
use unmenu_core::scrollbar::{self, ScrollableListContainer};
use unmenu_core::templates;
use unnoise_core::weather::WeatherForecastPreview;
use unplayer_core::colors::player_color;
use unprofile_core::store::PlayerProfileStore;
use unrender_std::resources::sprite_registry::SpriteRegistry;
use unrender_std::weather_art::WeatherUiIcons;
use unreplicon_core::components::{LobbyInfo, LobbyVanManifest, ServerGamePhase};
use unreplicon_core::messages::{
    ReportLockerSnapshot, RequestAutoPackRequired, RequestClearMyStakedGear,
    RequestSelectDifficulty, RequestSelectMap, RequestStakeGear, RequestStartMission,
    RequestUnstashGear,
};
use unreplicon_core::resources::{LocalPlayer, MissionAutoJoinArmed};

use crate::state::{
    DeployInFlight, LoadoutStagingContext, LoadoutStagingMode, LoadoutStatusBanner, StagedMapSeed,
    build_locker_snapshot, can_request_stake, manifest_player_pledged, manifest_readiness_summary,
    manifest_total_for_kind, map_weather_icon, try_buy_gear, visible_catalog_kinds,
    weather_icon_tint,
};

// Palette matching Unhaunter's haunted-menu aesthetic (translucent dark glass + warm amber accent)
const BG_SIDEBAR: Color = Color::srgba(0.04, 0.05, 0.07, 0.84);
const BG_PANEL_GLASS: Color = Color::srgba(0.05, 0.06, 0.08, 0.78);
const BG_CARD: Color = Color::srgba(0.09, 0.11, 0.14, 0.86);
const BG_ROW: Color = Color::srgba(0.09, 0.11, 0.15, 0.88);
const BG_ROW_ALT: Color = Color::srgba(0.11, 0.13, 0.17, 0.88);

const BG_BTN: Color = Color::srgba(0.16, 0.20, 0.26, 0.96);
const BG_BTN_HOVER: Color = Color::srgba(0.25, 0.30, 0.38, 0.99);
const BG_BTN_PRESS: Color = Color::srgba(0.11, 0.14, 0.18, 1.0);

const BG_BTN_PRIMARY: Color = Color::srgba(0.12, 0.46, 0.34, 0.98);
const BG_BTN_PRIMARY_HOVER: Color = Color::srgba(0.16, 0.58, 0.42, 1.0);
const BG_BTN_PRIMARY_PRESS: Color = Color::srgba(0.09, 0.36, 0.26, 1.0);

const BG_BTN_DISABLED: Color = Color::srgba(0.16, 0.18, 0.21, 0.75);

const BG_BTN_BACK: Color = Color::srgba(0.32, 0.13, 0.15, 0.96);
const BG_BTN_BACK_HOVER: Color = Color::srgba(0.44, 0.17, 0.19, 0.99);
const BG_BTN_BACK_PRESS: Color = Color::srgba(0.24, 0.10, 0.12, 1.0);

const BORDER_SUBTLE: Color = Color::srgba(0.32, 0.36, 0.43, 0.65);
const BORDER_AMBER: Color = Color::srgba(0.95, 0.56, 0.16, 0.92);
const BORDER_CYAN: Color = Color::srgba(0.30, 0.78, 0.92, 0.90);
const BORDER_RED: Color = Color::srgba(0.76, 0.30, 0.32, 0.85);

const COLOR_TEXT: Color = Color::srgb(0.94, 0.95, 0.97);
const COLOR_SUBTITLE: Color = Color::srgb(0.75, 0.80, 0.86);
const COLOR_MUTED: Color = Color::srgb(0.56, 0.62, 0.69);
const COLOR_AMBER: Color = Color::srgb(0.96, 0.64, 0.22);
const COLOR_GOOD: Color = Color::srgb(0.32, 0.88, 0.58);
const COLOR_BAD: Color = Color::srgb(0.94, 0.38, 0.38);
const COLOR_LOANER: Color = Color::srgb(0.45, 0.74, 0.86);

const SOUND_HOVER: &str = "sounds/click-hover.ogg";
const SOUND_CLICK: &str = "sounds/clicky-1.ogg";
const SOUND_BUY: &str = "sounds/clicky-2.ogg";
const SOUND_DEPLOY: &str = "sounds/knock-wood-1.ogg";
const SOUND_ERROR: &str = "sounds/invalid-action-buzz.ogg";

#[derive(Component)]
pub(crate) struct LoadoutUIRoot;

#[derive(Component)]
pub(crate) struct LoadoutCamera;

#[derive(Component)]
pub(crate) struct BankText;

#[derive(Component)]
pub(crate) struct LevelText;

#[derive(Component)]
pub(crate) struct ReadinessText;

#[derive(Component)]
pub(crate) struct BannerText;

#[derive(Component)]
pub(crate) struct LegendContainer;

#[derive(Component)]
pub(crate) struct RowOwnedText(GearKind);

#[derive(Component)]
pub(crate) struct RowVanText(GearKind);

#[derive(Component)]
pub(crate) struct RowPipsContainer(GearKind);

#[derive(Component)]
pub(crate) struct DeployButton;

#[derive(Component, Clone, Copy, Debug)]
pub(crate) enum LoadoutAction {
    Buy(GearKind),
    Stake(GearKind),
    Unstash(GearKind),
    FundRequired,
    TopUpReserve50,
    AutoPackRequired,
    RemoveMyGear,
    DeployMission,
    Back,
}

#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LoadoutHostMode {
    pub is_lobby: bool,
}

/// Tracks the last rendered `LobbyInfo` + `LobbyVanManifest` fingerprint so
/// `refresh_loadout_ui` only rebuilds `LegendContainer` and `RowPipsContainer` when data changes.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LastRenderedLoadoutFingerprint(pub Option<u64>);

fn compute_loadout_fingerprint(
    local_uuid: Option<uuid::Uuid>,
    lobby: Option<&LobbyInfo>,
    manifest: Option<&LobbyVanManifest>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    local_uuid.hash(&mut hasher);
    if let Some(lobby) = lobby {
        lobby.players.len().hash(&mut hasher);
        for p in &lobby.players {
            p.player_uuid.hash(&mut hasher);
            p.tint_color_index.hash(&mut hasher);
            p.nickname.hash(&mut hasher);
        }
    }
    if let Some(m) = manifest {
        m.difficulty_id.hash(&mut hasher);
        for &k in &m.loaners {
            std::mem::discriminant(&k).hash(&mut hasher);
        }
        for pl in &m.pledges {
            pl.owner_uuid.hash(&mut hasher);
            std::mem::discriminant(&pl.kind).hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Spec 25: Required Coverage is the resolved contract coverage term (no Risk Tier surcharge).
fn effective_deposit_for_ctx(
    ctx: &LoadoutStagingContext,
    _profile: Option<&PlayerProfileStore>,
) -> i64 {
    ctx.required_deposit.max(0)
}

fn player_pledged_gear_value(
    manifest: Option<&LobbyVanManifest>,
    local_uuid: Option<uuid::Uuid>,
) -> i64 {
    let (Some(m), Some(uid)) = (manifest, local_uuid) else {
        return 0;
    };
    m.pledges
        .iter()
        .filter(|p| p.owner_uuid == uid)
        .map(|p| gear_price(p.kind).unwrap_or(0))
        .sum()
}

fn is_deploy_phase_ready(
    server_phase: Option<&ServerGamePhase>,
    manifest: Option<&LobbyVanManifest>,
    active_difficulty: Difficulty,
    has_free_agency: bool,
) -> bool {
    if server_phase != Some(&ServerGamePhase::Lobby) {
        return false;
    }
    let Some(manifest) = manifest else {
        return false;
    };
    if manifest.difficulty_id != active_difficulty.to_string() {
        return false;
    }
    has_free_agency
        || manifest_readiness_summary(active_difficulty, manifest)
            .2
            .is_empty()
}

/// Set to `true` when entering `SoloPreLaunch` so we emit one `RequestAutoPackRequired`
/// once the server is in `ServerGamePhase::Lobby` and `LobbyVanManifest` matches `ctx.difficulty`.
#[derive(Resource, Debug, Default)]
pub(crate) struct AutoPackOnEntryPending(pub bool);

/// Tracks one-shot `RequestSelectDifficulty` syncing when entering `SoloPreLaunch`,
/// retrying cleanly if the player entered during `ServerGamePhase::Concluding`.
#[derive(Resource, Debug, Default)]
pub(crate) struct DifficultySyncState {
    pub pending: bool,
    pub sent_while_in_lobby: bool,
}

fn format_commas(n: i64) -> String {
    let neg = n < 0;
    let s = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 1);
    if neg {
        out.push('-');
    }
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn gear_display_name(kind: GearKind) -> &'static str {
    match kind {
        GearKind::None => "None",
        GearKind::Flashlight => "Flashlight",
        GearKind::Thermometer => "Thermometer",
        GearKind::EMFMeter => "EMF Meter",
        GearKind::UVTorch => "UV Torch",
        GearKind::Videocam => "Video Camera",
        GearKind::Recorder => "Recorder",
        GearKind::GeigerCounter => "Geiger Counter",
        GearKind::RedTorch => "Red Torch",
        GearKind::ThermalImager => "Thermal Imager",
        GearKind::Photocam => "Photo Camera",
        GearKind::SpiritBox => "Spirit Box",
        GearKind::MotionSensor => "Motion Sensor",
        GearKind::Salt => "Salt",
        GearKind::SageBundle => "Sage Bundle",
        GearKind::QuartzStone => "Quartz Stone",
        GearKind::Compass => "Compass",
        GearKind::EStaticMeter => "E-Static Meter",
        GearKind::IonMeter => "Ion Meter",
        GearKind::RepellentFlask => "Repellent Flask",
    }
}

fn gear_subtitle(kind: GearKind) -> &'static str {
    match kind {
        GearKind::Thermometer => "Evidence: Freezing Temps (< 0°C)",
        GearKind::EMFMeter => "Evidence: EMF Level 5",
        GearKind::UVTorch => "Evidence: UV Ectoplasm",
        GearKind::Videocam => "Evidence: Floating Orbs · Van CCTV Feed",
        GearKind::Recorder => "Evidence: EVP Recording · Remote Van Mic",
        GearKind::GeigerCounter => "Evidence: 500+ cpm Radiation",
        GearKind::RedTorch => "Evidence: RL Presence",
        GearKind::SpiritBox => "Evidence: Spirit Box Vocal Response",
        GearKind::Flashlight => "Light: Primary Illumination Beam",
        GearKind::MotionSensor => "Recon: 4.5m IR Tripwire · Van Map Alert",
        GearKind::Salt => "Consumable (4 piles): Traces & slows ghost steps (lost if used)",
        GearKind::SageBundle => "Consumable (8s burn): Pacifies nearby entity (lost if lit)",
        GearKind::QuartzStone => "High-Stakes Ward: Absorbs hunt strikes - LOST IF CRACKED!",
        GearKind::Compass => "Experimental: Magnetic anomaly needle",
        GearKind::EStaticMeter => "Experimental: Electrostatic field meter",
        GearKind::IonMeter => "Experimental: Ambient ionization meter",
        GearKind::ThermalImager => "Recon: Thermal imaging camera",
        GearKind::Photocam => "Recon: Instant photo camera",
        GearKind::RepellentFlask => "Consumable: Crafted repellent flask",
        GearKind::None => "",
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_staging_ui(
    mut commands: Commands,
    menu_assets: Option<Res<MenuAssets>>,
    gear_assets: Option<Res<GearAssets>>,
    gear_registry: Option<Res<GearSpawnerRegistry>>,
    sprite_registry: Option<Res<SpriteRegistry>>,
    weather_icons: Option<Res<WeatherUiIcons>>,
    mut images: Option<ResMut<Assets<Image>>>,
    mut staged_seed: Option<ResMut<StagedMapSeed>>,
    time: Option<Res<Time>>,
    profile: Option<Res<PlayerProfileStore>>,
    ctx: Res<LoadoutStagingContext>,
    mut banner: ResMut<LoadoutStatusBanner>,
    mut auto_pack_pending: ResMut<AutoPackOnEntryPending>,
    mut diff_sync: Option<ResMut<DifficultySyncState>>,
    mut deploy_in_flight: Option<ResMut<DeployInFlight>>,
    mut last_fp: Option<ResMut<LastRenderedLoadoutFingerprint>>,
) {
    banner.clear_unless_preserved();
    if let Some(in_flight) = deploy_in_flight.as_mut() {
        in_flight.0 = false;
    }
    if let Some(fp) = last_fp.as_mut() {
        fp.0 = None;
    }
    let weather_preview = if ctx.mode == LoadoutStagingMode::SoloPreLaunch {
        if let Some(sync) = diff_sync.as_mut() {
            sync.pending = true;
            sync.sent_while_in_lobby = false;
        }
        auto_pack_pending.0 = true;
        let entropy = time.map_or(1, |t| t.elapsed().as_nanos() as u64);
        let seed = staged_seed.as_mut().map_or_else(
            || unnoise_core::weather::mix_u64(entropy ^ 0x9e37_79b9_7f4a_7c15),
            |s| s.ensure_rolled(entropy),
        );
        Some(WeatherForecastPreview::from_contract(
            &ctx.map_filepath,
            seed,
            ctx.difficulty,
        ))
    } else {
        if let Some(sync) = diff_sync.as_mut() {
            sync.pending = false;
            sync.sent_while_in_lobby = false;
        }
        auto_pack_pending.0 = false;
        if let Some(s) = staged_seed.as_mut() {
            s.clear();
        }
        None
    };
    let created_icons = if weather_icons.is_none() {
        images.as_mut().map(|imgs| {
            let icons = WeatherUiIcons::create(imgs);
            commands.insert_resource(icons.clone());
            icons
        })
    } else {
        None
    };
    let icons_ref = weather_icons.as_deref().or(created_icons.as_ref());
    let Some(menu_assets) = menu_assets else {
        return;
    };
    commands.insert_resource(LoadoutHostMode { is_lobby: false });
    commands.spawn((Camera2d, LoadoutCamera));
    let effective_deposit = effective_deposit_for_ctx(&ctx, profile.as_deref());
    build_loadout_panel(
        &mut commands,
        &menu_assets,
        gear_assets.as_deref(),
        gear_registry.as_deref(),
        sprite_registry.as_deref(),
        icons_ref,
        weather_preview.as_ref(),
        false,
        &ctx,
        effective_deposit,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_lobby_loadout_ui(
    mut commands: Commands,
    menu_assets: Option<Res<MenuAssets>>,
    gear_assets: Option<Res<GearAssets>>,
    gear_registry: Option<Res<GearSpawnerRegistry>>,
    sprite_registry: Option<Res<SpriteRegistry>>,
    profile: Option<Res<PlayerProfileStore>>,
    ctx: Res<LoadoutStagingContext>,
    mut banner: ResMut<LoadoutStatusBanner>,
    mut auto_pack_pending: ResMut<AutoPackOnEntryPending>,
    mut deploy_in_flight: Option<ResMut<DeployInFlight>>,
    mut last_fp: Option<ResMut<LastRenderedLoadoutFingerprint>>,
) {
    banner.clear_unless_preserved();
    auto_pack_pending.0 = false;
    if let Some(in_flight) = deploy_in_flight.as_mut() {
        in_flight.0 = false;
    }
    if let Some(fp) = last_fp.as_mut() {
        fp.0 = None;
    }
    let Some(menu_assets) = menu_assets else {
        return;
    };
    commands.insert_resource(LoadoutHostMode { is_lobby: true });
    let effective_deposit = effective_deposit_for_ctx(&ctx, profile.as_deref());
    build_loadout_panel(
        &mut commands,
        &menu_assets,
        gear_assets.as_deref(),
        gear_registry.as_deref(),
        sprite_registry.as_deref(),
        None,
        None,
        true,
        &ctx,
        effective_deposit,
    );
}

pub(crate) fn cleanup_loadout_ui(
    mut commands: Commands,
    q_root: Query<Entity, With<LoadoutUIRoot>>,
    q_cam: Query<Entity, With<LoadoutCamera>>,
    mut auto_pack_pending: ResMut<AutoPackOnEntryPending>,
    mut diff_sync: Option<ResMut<DifficultySyncState>>,
    mut deploy_in_flight: Option<ResMut<DeployInFlight>>,
    mut staged_seed: Option<ResMut<StagedMapSeed>>,
) {
    auto_pack_pending.0 = false;
    if let Some(sync) = diff_sync.as_mut() {
        sync.pending = false;
        sync.sent_while_in_lobby = false;
    }
    if let Some(in_flight) = deploy_in_flight.as_mut() {
        in_flight.0 = false;
    }
    if let Some(seed) = staged_seed.as_mut() {
        seed.clear();
    }
    for e in q_root.iter() {
        commands.entity(e).despawn();
    }
    for e in q_cam.iter() {
        commands.entity(e).despawn();
    }
}

/// R-1: Syncs `ctx.difficulty` to the server once `ServerGamePhase::Lobby` is active,
/// avoiding permanent deadlock if the player entered `LoadoutStaging` during `Concluding`.
pub(crate) fn handle_difficulty_sync_on_entry(
    mut sync: ResMut<DifficultySyncState>,
    q_phase: Query<&ServerGamePhase, With<LobbyInfo>>,
    q_manifest: Query<&LobbyVanManifest>,
    ctx: Res<LoadoutStagingContext>,
    mut select_difficulty: MessageWriter<RequestSelectDifficulty>,
) {
    if !sync.pending || ctx.mode != LoadoutStagingMode::SoloPreLaunch {
        return;
    }
    let Ok(phase) = q_phase.single() else {
        return;
    };
    if *phase != ServerGamePhase::Lobby {
        sync.sent_while_in_lobby = false;
        return;
    }
    let target = ctx.difficulty.to_string();
    if let Ok(manifest) = q_manifest.single()
        && manifest.difficulty_id == target
    {
        sync.pending = false;
        sync.sent_while_in_lobby = false;
        return;
    }
    if !sync.sent_while_in_lobby {
        select_difficulty.write(RequestSelectDifficulty {
            difficulty_id: target,
        });
        sync.sent_while_in_lobby = true;
    }
}

pub(crate) fn handle_auto_pack_on_entry(
    mut pending: ResMut<AutoPackOnEntryPending>,
    q_phase: Query<&ServerGamePhase, With<LobbyInfo>>,
    q_manifest: Query<&LobbyVanManifest>,
    ctx: Res<LoadoutStagingContext>,
    profile: Option<Res<PlayerProfileStore>>,
    free_agency_gear: Option<Res<DevFreeAgencyGear>>,
    mut ev_autopack: MessageWriter<RequestAutoPackRequired>,
) {
    if !pending.0 || ctx.mode != LoadoutStagingMode::SoloPreLaunch {
        return;
    }
    // R-1: wait until the server is actually in Lobby before evaluating auto-pack.
    if q_phase.single().ok() != Some(&ServerGamePhase::Lobby) {
        return;
    }
    let Ok(manifest) = q_manifest.single() else {
        return;
    };
    // H-5: wait until RequestSelectDifficulty has updated LobbyVanManifest so we
    // don't evaluate and consume AutoPackOnEntryPending against the previous contract.
    if manifest.difficulty_id != ctx.difficulty.to_string() {
        return;
    }
    pending.0 = false;
    if free_agency_gear.is_some() {
        return;
    }
    let (_, _, missing) = manifest_readiness_summary(ctx.difficulty, manifest);
    if missing.is_empty() {
        return;
    }
    let owns_any_missing = profile.as_deref().is_some_and(|p| {
        missing
            .iter()
            .any(|kind| p.gear_locker.get(kind).copied().unwrap_or(0) > 0)
    });
    if owns_any_missing {
        ev_autopack.write(RequestAutoPackRequired);
    }
}

fn spawn_action_btn(
    parent: &mut ChildSpawnerCommands,
    menu_assets: &MenuAssets,
    label: &str,
    action: LoadoutAction,
    bg: Color,
    min_width: f32,
    font_size: f32,
) -> Entity {
    parent
        .spawn((
            Button,
            Interaction::None,
            Node {
                padding: UiRect::axes(Val::Px(12.0 * UI_SCALE), Val::Px(7.0 * UI_SCALE)),
                min_width: Val::Px(min_width * UI_SCALE),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(Val::Px(1.5)),
                ..default()
            },
            BackgroundColor(bg),
            BorderColor::all(BORDER_SUBTLE),
            action,
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(label),
                TextFont {
                    font: menu_assets.font_titillium_regular.clone(),
                    font_size: font_size * FONT_SCALE,
                    ..default()
                },
                TextColor(COLOR_TEXT),
            ));
        })
        .id()
}

#[allow(clippy::too_many_arguments)]
fn build_loadout_panel(
    commands: &mut Commands,
    menu_assets: &MenuAssets,
    gear_assets: Option<&GearAssets>,
    gear_registry: Option<&GearSpawnerRegistry>,
    sprite_registry: Option<&SpriteRegistry>,
    weather_icons: Option<&WeatherUiIcons>,
    weather_preview: Option<&WeatherForecastPreview>,
    is_lobby: bool,
    ctx: &LoadoutStagingContext,
    effective_deposit: i64,
) {
    let show_staking = is_lobby || ctx.mode == LoadoutStagingMode::SoloPreLaunch;
    let breadcrumb = if is_lobby {
        "Lobby  >  Van Loadout & Shop"
    } else if ctx.mode == LoadoutStagingMode::SoloPreLaunch {
        "Mission Select  >  Prepare Van Loadout"
    } else {
        "Main Menu  >  Equipment Shop"
    };
    let panel_title = if is_lobby {
        "Lobby Equipment & Van Stash"
    } else if ctx.mode == LoadoutStagingMode::SoloPreLaunch {
        "Prepare Equipment & Van Stash"
    } else {
        "Equipment Shop & Locker"
    };
    let diff_name = ctx.difficulty.difficulty_name();
    let kinds = visible_catalog_kinds();

    commands
        .spawn((
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                position_type: PositionType::Absolute,
                flex_direction: FlexDirection::Row,
                padding: UiRect::all(Val::Px(22.0 * UI_SCALE)),
                column_gap: Val::Px(18.0 * UI_SCALE),
                ..default()
            },
            LoadoutUIRoot,
        ))
        .with_children(|root| {
            // Reuse Unhaunter's haunted-house backdrop + logo
            templates::create_background(root, menu_assets);
            if !is_lobby {
                templates::create_logo(root, menu_assets);
            }

            // =================================================================
            // LEFT SIDEBAR — Briefing Card, Color Legend & Bank Status
            // =================================================================
            root.spawn((
                Node {
                    width: Val::Px(368.0 * UI_SCALE),
                    flex_shrink: 0.0,
                    align_self: AlignSelf::Stretch,
                    margin: UiRect::top(Val::Px(if is_lobby { 0.0 } else { 78.0 } * UI_SCALE)),
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::all(Val::Px(18.0 * UI_SCALE)),
                    border: UiRect::all(Val::Px(1.5)),
                    row_gap: Val::Px(14.0 * UI_SCALE),
                    ..default()
                },
                BackgroundColor(BG_SIDEBAR),
                BorderColor::all(BORDER_SUBTLE),
            ))
            .with_children(|sidebar| {
                sidebar
                    .spawn(Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(14.0 * UI_SCALE),
                        ..default()
                    })
                    .with_children(|top| {
                        // Breadcrumb
                        top.spawn((
                            Text::new(breadcrumb),
                            TextFont {
                                font: menu_assets.font_titillium_regular.clone(),
                                font_size: 13.5 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(menu_colors::MENU_DESC_TEXT_COLOR),
                        ));

                        // Mission Briefing Card (SoloPreLaunch & Lobby)
                        if show_staking {
                            top.spawn((
                                Node {
                                    width: Val::Percent(100.0),
                                    flex_direction: FlexDirection::Column,
                                    padding: UiRect::all(Val::Px(14.0 * UI_SCALE)),
                                    row_gap: Val::Px(8.0 * UI_SCALE),
                                    border: UiRect::all(Val::Px(1.0)),
                                    ..default()
                                },
                                BackgroundColor(BG_CARD),
                                BorderColor::all(BORDER_AMBER),
                            ))
                            .with_children(|card| {
                                card.spawn((
                                    Text::new("CONTRACT BRIEFING"),
                                    TextFont {
                                        font: menu_assets.font_kode_bold.clone(),
                                        font_size: 12.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_AMBER),
                                ));

                                if !is_lobby && !ctx.map_display_name.is_empty() {
                                    card.spawn((
                                        Text::new(ctx.map_display_name.clone()),
                                        TextFont {
                                            font: menu_assets.font_londrina_light.clone(),
                                            font_size: 28.0 * FONT_SCALE,
                                            ..default()
                                        },
                                        TextColor(COLOR_TEXT),
                                    ));
                                }

                                if let Some(preview) = weather_preview {
                                    let tint = weather_icon_tint(preview.icon);
                                    card.spawn(Node {
                                        width: Val::Percent(100.0),
                                        flex_direction: FlexDirection::Row,
                                        align_items: AlignItems::Center,
                                        column_gap: Val::Px(7.0 * UI_SCALE),
                                        padding: UiRect::axes(
                                            Val::Px(8.0 * UI_SCALE),
                                            Val::Px(5.0 * UI_SCALE),
                                        ),
                                        border: UiRect::all(Val::Px(1.0)),
                                        ..default()
                                    })
                                    .insert((
                                        BackgroundColor(Color::srgba(0.05, 0.07, 0.10, 0.90)),
                                        BorderColor::all(BORDER_SUBTLE),
                                    ))
                                    .with_children(|wx| {
                                        if let Some(icons) = weather_icons {
                                            wx.spawn((
                                                Node {
                                                    width: Val::Px(20.0 * UI_SCALE),
                                                    height: Val::Px(20.0 * UI_SCALE),
                                                    flex_shrink: 0.0,
                                                    ..default()
                                                },
                                                ImageNode {
                                                    image: icons.weather_handle(map_weather_icon(
                                                        preview.icon,
                                                    )),
                                                    color: tint,
                                                    ..default()
                                                },
                                            ));
                                        }
                                        wx.spawn((
                                            Text::new(preview.summary_line()),
                                            TextFont {
                                                font: menu_assets.font_titillium_regular.clone(),
                                                font_size: 13.0 * FONT_SCALE,
                                                ..default()
                                            },
                                            TextColor(tint),
                                        ));
                                    });
                                }

                                card.spawn((
                                    Text::new(format!("Difficulty: {diff_name}")),
                                    TextFont {
                                        font: menu_assets.font_titillium_regular.clone(),
                                        font_size: 15.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_SUBTITLE),
                                ));

                                if show_staking {
                                    let cov_label = if effective_deposit <= 0 {
                                        "Required Coverage: Free ($0)".to_string()
                                    } else {
                                        format!(
                                            "Required Coverage: ${}",
                                            format_commas(effective_deposit)
                                        )
                                    };
                                    card.spawn((
                                        Text::new(cov_label),
                                        TextFont {
                                            font: menu_assets.font_kode_bold.clone(),
                                            font_size: 14.0 * FONT_SCALE,
                                            ..default()
                                        },
                                        TextColor(COLOR_TEXT),
                                    ));
                                }

                                card.spawn((
                                    Text::new(""),
                                    TextFont {
                                        font: menu_assets.font_kode_bold.clone(),
                                        font_size: 14.5 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_AMBER),
                                    ReadinessText,
                                ));
                            });

                            // Squad / Ownership Color Legend
                            top.spawn((
                                Node {
                                    width: Val::Percent(100.0),
                                    flex_direction: FlexDirection::Column,
                                    padding: UiRect::all(Val::Px(12.0 * UI_SCALE)),
                                    row_gap: Val::Px(6.0 * UI_SCALE),
                                    border: UiRect::all(Val::Px(1.0)),
                                    ..default()
                                },
                                BackgroundColor(BG_CARD),
                                BorderColor::all(BORDER_SUBTLE),
                            ))
                            .with_children(|legend_card| {
                                legend_card.spawn((
                                    Text::new("OWNERSHIP LEGEND"),
                                    TextFont {
                                        font: menu_assets.font_kode_bold.clone(),
                                        font_size: 11.5 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_SUBTITLE),
                                ));
                                legend_card.spawn((
                                    Node {
                                        flex_direction: FlexDirection::Column,
                                        row_gap: Val::Px(5.0 * UI_SCALE),
                                        ..default()
                                    },
                                    LegendContainer,
                                ));
                            });
                        } else {
                            top.spawn((
                                Node {
                                    width: Val::Percent(100.0),
                                    flex_direction: FlexDirection::Column,
                                    padding: UiRect::all(Val::Px(14.0 * UI_SCALE)),
                                    row_gap: Val::Px(6.0 * UI_SCALE),
                                    border: UiRect::all(Val::Px(1.0)),
                                    ..default()
                                },
                                BackgroundColor(BG_CARD),
                                BorderColor::all(BORDER_SUBTLE),
                            ))
                            .with_children(|info| {
                                info.spawn((
                                    Text::new("EQUIPMENT LOCKER"),
                                    TextFont {
                                        font: menu_assets.font_kode_bold.clone(),
                                        font_size: 12.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_AMBER),
                                ));
                                info.spawn((
                                    Text::new(
                                        "Buy tools into your persistent Locker. Stage them in the Van before deploying.",
                                    ),
                                    TextFont {
                                        font: menu_assets.font_titillium_regular.clone(),
                                        font_size: 14.0 * FONT_SCALE,
                                        ..default()
                                    },
                                    TextColor(COLOR_SUBTITLE),
                                ));
                            });
                        }
                    });

                // Bottom of Sidebar: Bank Balance & Player Level
                sidebar
                    .spawn((
                        Node {
                            width: Val::Percent(100.0),
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(Val::Px(14.0 * UI_SCALE)),
                            row_gap: Val::Px(4.0 * UI_SCALE),
                            border: UiRect::all(Val::Px(1.0)),
                            ..default()
                        },
                        BackgroundColor(BG_CARD),
                        BorderColor::all(BORDER_SUBTLE),
                    ))
                    .with_children(|bank_card| {
                        bank_card.spawn((
                            Text::new("Bank: $0"),
                            TextFont {
                                font: menu_assets.font_kode_bold.clone(),
                                font_size: 20.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_GOOD),
                            BankText,
                        ));
                        bank_card.spawn((
                            Text::new("Reserve: $0 / $500\nInsured Gear: $0 / $1,000\nLevel 1"),
                            TextFont {
                                font: menu_assets.font_titillium_regular.clone(),
                                font_size: 13.5 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_SUBTITLE),
                            LevelText,
                        ));
                        bank_card
                            .spawn(Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Row,
                                column_gap: Val::Px(6.0 * UI_SCALE),
                                margin: UiRect::top(Val::Px(4.0 * UI_SCALE)),
                                ..default()
                            })
                            .with_children(|rbtns| {
                                if show_staking {
                                    spawn_action_btn(
                                        rbtns,
                                        menu_assets,
                                        "Fund Req.",
                                        LoadoutAction::FundRequired,
                                        BG_BTN,
                                        164.0,
                                        11.0,
                                    );
                                }
                                spawn_action_btn(
                                    rbtns,
                                    menu_assets,
                                    "Top Up +$50",
                                    LoadoutAction::TopUpReserve50,
                                    BG_BTN,
                                    118.0,
                                    11.0,
                                );
                            });
                    });
            });

            // =================================================================
            // RIGHT GLASS PANEL — Scrollable Gear Catalog + Footer Actions
            // =================================================================
            root.spawn((
                Node {
                    flex_grow: 1.0,
                    height: Val::Percent(100.0),
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(Val::Px(20.0 * UI_SCALE)),
                    row_gap: Val::Px(10.0 * UI_SCALE),
                    border: UiRect::all(Val::Px(1.5)),
                    ..default()
                },
                BackgroundColor(BG_PANEL_GLASS),
                BorderColor::all(BORDER_SUBTLE),
            ))
            .with_children(|panel| {
                // Header
                panel
                    .spawn(Node {
                        width: Val::Percent(100.0),
                        justify_content: JustifyContent::SpaceBetween,
                        align_items: AlignItems::Center,
                        ..default()
                    })
                    .with_children(|hdr| {
                        hdr.spawn((
                            Text::new(panel_title),
                            TextFont {
                                font: menu_assets.font_londrina_light.clone(),
                                font_size: 36.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(menu_colors::MENU_ITEM_COLOR_ON),
                        ));
                        hdr.spawn((
                            Text::new(""),
                            TextFont {
                                font: menu_assets.font_titillium_regular.clone(),
                                font_size: 14.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(COLOR_AMBER),
                            BannerText,
                        ));
                    });

                // Scrollable List + Native Unhaunter Scrollbar
                panel
                    .spawn(Node {
                        width: Val::Percent(100.0),
                        flex_grow: 1.0,
                        flex_direction: FlexDirection::Row,
                        column_gap: Val::Px(8.0 * UI_SCALE),
                        min_height: Val::Px(0.0),
                        ..default()
                    })
                    .with_children(|scroll_row| {
                        scroll_row
                            .spawn((
                                Node {
                                    flex_grow: 1.0,
                                    height: Val::Percent(100.0),
                                    flex_direction: FlexDirection::Column,
                                    row_gap: Val::Px(6.0 * UI_SCALE),
                                    padding: UiRect::right(Val::Px(6.0 * UI_SCALE)),
                                    overflow: Overflow::scroll_y(),
                                    ..default()
                                },
                                ScrollableListContainer,
                                ScrollPosition::default(),
                            ))
                            .with_children(|list| {
                                for (row_idx, kind) in kinds.into_iter().enumerate() {
                                    let price = gear_price(kind).unwrap_or(0);
                                    let cap = gear_max_per_van(kind);
                                    let hint_label = gear_subtitle(kind);
                                    let row_bg = if row_idx % 2 == 0 {
                                        BG_ROW
                                    } else {
                                        BG_ROW_ALT
                                    };
                                    let icon_index = if let (Some(reg), Some(sreg)) =
                                        (gear_registry, sprite_registry)
                                    {
                                        let sprite_idx = reg
                                            .metadata
                                            .get(&kind)
                                            .map(|m| m.sprite_idx.clone())
                                            .unwrap_or_else(|| VisualKey::new(VisualKey::NONE));
                                        Some(sreg.get(&sprite_idx))
                                    } else {
                                        None
                                    };

                                    list.spawn((
                                        Node {
                                            width: Val::Percent(100.0),
                                            min_height: Val::Px(56.0 * UI_SCALE),
                                            flex_shrink: 0.0,
                                            padding: UiRect::axes(
                                                Val::Px(14.0 * UI_SCALE),
                                                Val::Px(8.0 * UI_SCALE),
                                            ),
                                            justify_content: JustifyContent::SpaceBetween,
                                            align_items: AlignItems::Center,
                                            column_gap: Val::Px(12.0 * UI_SCALE),
                                            border: UiRect::all(Val::Px(1.0)),
                                            ..default()
                                        },
                                        BackgroundColor(row_bg),
                                        BorderColor::all(BORDER_SUBTLE),
                                    ))
                                    .with_children(|row| {
                                        // Left: 32x32 item sprite + readable name + 1-line functional hint
                                        row.spawn(Node {
                                            flex_direction: FlexDirection::Row,
                                            align_items: AlignItems::Center,
                                            column_gap: Val::Px(12.0 * UI_SCALE),
                                            flex_grow: 1.0,
                                            min_width: Val::Px(280.0 * UI_SCALE),
                                            ..default()
                                        })
                                        .with_children(|left| {
                                            if let (Some(ga), Some(idx)) = (gear_assets, icon_index)
                                            {
                                                left.spawn((
                                                    ImageNode {
                                                        image: ga.gear.clone(),
                                                        texture_atlas: Some(TextureAtlas {
                                                            index: idx,
                                                            layout: ga.gear_layout.clone(),
                                                        }),
                                                        ..default()
                                                    },
                                                    Node {
                                                        width: Val::Px(52.0 * UI_SCALE),
                                                        height: Val::Px(52.0 * UI_SCALE),
                                                        flex_shrink: 0.0,
                                                        ..default()
                                                    },
                                                ));
                                            }
                                            left.spawn(Node {
                                                flex_direction: FlexDirection::Column,
                                                row_gap: Val::Px(2.0 * UI_SCALE),
                                                ..default()
                                            })
                                            .with_children(|labels| {
                                                labels.spawn((
                                                    Text::new(gear_display_name(kind)),
                                                    TextFont {
                                                        font: menu_assets
                                                            .font_titillium_regular
                                                            .clone(),
                                                        font_size: 19.0 * FONT_SCALE,
                                                        ..default()
                                                    },
                                                    TextColor(COLOR_TEXT),
                                                ));
                                                labels.spawn((
                                                    Text::new(hint_label),
                                                    TextFont {
                                                        font: menu_assets
                                                            .font_titillium_regular
                                                            .clone(),
                                                        font_size: 13.5 * FONT_SCALE,
                                                        ..default()
                                                    },
                                                    TextColor(COLOR_SUBTITLE),
                                                ));
                                            });
                                        });

                                        // Middle: Owned + fixed-width Van column WITH aligned ownership pips
                                        row.spawn(Node {
                                            flex_direction: FlexDirection::Row,
                                            column_gap: Val::Px(16.0 * UI_SCALE),
                                            align_items: AlignItems::Center,
                                            flex_shrink: 0.0,
                                            margin: UiRect::right(Val::Px(10.0 * UI_SCALE)),
                                            ..default()
                                        })
                                        .with_children(|mid| {
                                            mid.spawn((
                                                Text::new("Owned: 0"),
                                                TextFont {
                                                    font: menu_assets.font_kode_bold.clone(),
                                                    font_size: 13.5 * FONT_SCALE,
                                                    ..default()
                                                },
                                                TextColor(COLOR_TEXT),
                                                RowOwnedText(kind),
                                            ));
                                            if show_staking {
                                                mid.spawn(Node {
                                                    min_width: Val::Px(210.0 * UI_SCALE),
                                                    flex_direction: FlexDirection::Column,
                                                    row_gap: Val::Px(3.0 * UI_SCALE),
                                                    align_items: AlignItems::End,
                                                    ..default()
                                                })
                                                .with_children(|van_col| {
                                                    van_col.spawn((
                                                        Text::new(format!("Van: 0/{cap}")),
                                                        TextFont {
                                                            font: menu_assets
                                                                .font_kode_bold
                                                                .clone(),
                                                            font_size: 13.5 * FONT_SCALE,
                                                            ..default()
                                                        },
                                                        TextColor(COLOR_MUTED),
                                                        RowVanText(kind),
                                                    ));
                                                    van_col.spawn((
                                                        Node {
                                                            flex_direction: FlexDirection::Row,
                                                            column_gap: Val::Px(4.0 * UI_SCALE),
                                                            align_items: AlignItems::Center,
                                                            min_height: Val::Px(9.0 * UI_SCALE),
                                                            ..default()
                                                        },
                                                        RowPipsContainer(kind),
                                                    ));
                                                });
                                            }
                                        });

                                        // Right: [Buy $X] [-] [+]
                                        row.spawn(Node {
                                            flex_direction: FlexDirection::Row,
                                            column_gap: Val::Px(6.0 * UI_SCALE),
                                            align_items: AlignItems::Center,
                                            flex_shrink: 0.0,
                                            ..default()
                                        })
                                        .with_children(|btns| {
                                            spawn_action_btn(
                                                btns,
                                                menu_assets,
                                                &format!("Buy ${price}"),
                                                LoadoutAction::Buy(kind),
                                                BG_BTN,
                                                96.0,
                                                14.0,
                                            );
                                            if show_staking {
                                                spawn_action_btn(
                                                    btns,
                                                    menu_assets,
                                                    "-",
                                                    LoadoutAction::Unstash(kind),
                                                    BG_BTN,
                                                    36.0,
                                                    15.0,
                                                );
                                                spawn_action_btn(
                                                    btns,
                                                    menu_assets,
                                                    "+",
                                                    LoadoutAction::Stake(kind),
                                                    BG_BTN,
                                                    36.0,
                                                    15.0,
                                                );
                                            }
                                        });
                                    });
                                }
                                // Bottom scroll spacer so last item never touches edge
                                list.spawn(Node {
                                    width: Val::Percent(100.0),
                                    min_height: Val::Px(12.0 * UI_SCALE),
                                    flex_shrink: 0.0,
                                    ..default()
                                });
                            });

                        scrollbar::build_scrollbar_ui(scroll_row, menu_assets);
                    });

                // Footer Action Bar
                panel
                    .spawn(Node {
                        width: Val::Percent(100.0),
                        justify_content: JustifyContent::SpaceBetween,
                        align_items: AlignItems::Center,
                        padding: UiRect::top(Val::Px(8.0 * UI_SCALE)),
                        ..default()
                    })
                    .with_children(|footer| {
                        footer
                            .spawn(Node {
                                flex_direction: FlexDirection::Row,
                                column_gap: Val::Px(10.0 * UI_SCALE),
                                ..default()
                            })
                            .with_children(|left| {
                                spawn_action_btn(
                                    left,
                                    menu_assets,
                                    "Back [Esc]",
                                    LoadoutAction::Back,
                                    BG_BTN_BACK,
                                    118.0,
                                    14.5,
                                );
                                if show_staking {
                                    spawn_action_btn(
                                        left,
                                        menu_assets,
                                        "Auto-Pack Required",
                                        LoadoutAction::AutoPackRequired,
                                        BG_BTN,
                                        172.0,
                                        14.5,
                                    );
                                    spawn_action_btn(
                                        left,
                                        menu_assets,
                                        "Remove My Gear",
                                        LoadoutAction::RemoveMyGear,
                                        BG_BTN,
                                        152.0,
                                        14.5,
                                    );
                                }
                            });

                        if !is_lobby && ctx.mode == LoadoutStagingMode::SoloPreLaunch {
                            let e = spawn_action_btn(
                                footer,
                                menu_assets,
                                "Deploy Mission [Enter]",
                                LoadoutAction::DeployMission,
                                BG_BTN_PRIMARY,
                                200.0,
                                15.5,
                            );
                            footer.commands().entity(e).insert(DeployButton);
                        }
                    });
            });
        });
}

#[derive(SystemParam)]
pub(crate) struct LoadoutMessageWriters<'w> {
    ev_snapshot: MessageWriter<'w, ReportLockerSnapshot>,
    ev_reserve: MessageWriter<'w, unreplicon_core::messages::ReportInsuranceReserve>,
    ev_stake: MessageWriter<'w, RequestStakeGear>,
    ev_unstash: MessageWriter<'w, RequestUnstashGear>,
    ev_clear: MessageWriter<'w, RequestClearMyStakedGear>,
    ev_autopack: MessageWriter<'w, RequestAutoPackRequired>,
    ev_select_diff: MessageWriter<'w, RequestSelectDifficulty>,
    ev_select_map: MessageWriter<'w, RequestSelectMap>,
    ev_start: MessageWriter<'w, RequestStartMission>,
}

#[allow(clippy::too_many_arguments)]
fn try_deploy_mission(
    commands: &mut Commands,
    is_lobby: bool,
    ctx: &LoadoutStagingContext,
    active_difficulty: Difficulty,
    free_agency_gear: Option<&DevFreeAgencyGear>,
    server_phase: Option<&ServerGamePhase>,
    manifest: Option<&LobbyVanManifest>,
    deploy_in_flight: Option<&mut DeployInFlight>,
    profile: Option<&mut PlayerProfileStore>,
    reserve_cache: Option<&mut crate::systems::LastReportedLockerSnapshot>,
    banner: &mut LoadoutStatusBanner,
    mut staged_seed: Option<&mut StagedMapSeed>,
    time: &Time,
    current_difficulty: Option<&mut CurrentDifficulty>,
    auto_join: Option<&mut MissionAutoJoinArmed>,
    writers: &mut LoadoutMessageWriters,
    next_ui_state: &mut NextState<UIContextState>,
) {
    if is_lobby || ctx.mode != LoadoutStagingMode::SoloPreLaunch {
        return;
    }
    if deploy_in_flight.as_deref().is_some_and(|f| f.0) {
        return;
    }
    if server_phase != Some(&ServerGamePhase::Lobby) {
        banner.error("Server is still finalizing previous contract. Please wait...");
        FlatAudio::play_ui(commands, SOUND_ERROR, 0.45);
        return;
    }
    let Some(manifest) = manifest else {
        banner.error("Waiting for Van manifest from server...");
        FlatAudio::play_ui(commands, SOUND_ERROR, 0.45);
        return;
    };
    if manifest.difficulty_id != active_difficulty.to_string() {
        banner.error("Syncing contract difficulty with server...");
        FlatAudio::play_ui(commands, SOUND_ERROR, 0.45);
        return;
    }
    if free_agency_gear.is_none() {
        let (_, _, missing) = manifest_readiness_summary(active_difficulty, manifest);
        if !missing.is_empty() {
            banner.error(format!(
                "Missing required evidence tool(s): {}",
                missing
                    .iter()
                    .map(|&k| gear_display_name(k))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            FlatAudio::play_ui(commands, SOUND_ERROR, 0.45);
            return;
        }
    }
    if free_agency_gear.is_none()
        && let Some(profile) = profile.as_deref()
    {
        let required_coverage = ctx.required_deposit.max(0);
        if profile.progression.insurance_reserve < required_coverage {
            banner.error(format!(
                "Insufficient Insurance Reserve (${} / ${}). Fund Required from Bank to deploy.",
                format_commas(profile.progression.insurance_reserve.max(0)),
                format_commas(required_coverage)
            ));
            FlatAudio::play_ui(commands, SOUND_ERROR, 0.45);
            return;
        }
    }
    if let Some(profile) = profile.as_deref() {
        let reserve = profile.progression.insurance_reserve.max(0);
        if let Some(cache) = reserve_cache {
            cache.insurance_reserve = Some(reserve);
        }
        writers
            .ev_reserve
            .write(unreplicon_core::messages::ReportInsuranceReserve {
                insurance_reserve: reserve,
            });
    }
    if let Some(in_flight) = deploy_in_flight {
        in_flight.0 = true;
    }
    if let Some(diff) = current_difficulty {
        diff.0 = ctx.difficulty;
    }
    let map_seed = staged_seed.as_mut().map_or_else(
        || unnoise_core::weather::mix_u64(time.elapsed().as_nanos() as u64 ^ 0x9e37_79b9_7f4a_7c15),
        |s| s.ensure_rolled(time.elapsed().as_nanos() as u64),
    );
    writers.ev_select_diff.write(RequestSelectDifficulty {
        difficulty_id: ctx.difficulty.to_string(),
    });
    writers.ev_select_map.write(RequestSelectMap {
        map_filepath: ctx.map_filepath.clone(),
    });
    writers.ev_start.write(RequestStartMission { map_seed });
    if let Some(armed) = auto_join {
        armed.0 = true;
    }
    FlatAudio::play_ui(commands, SOUND_DEPLOY, 0.55);
    next_ui_state.set(UIContextState::MissionLoading);
}

#[derive(SystemParam)]
pub(crate) struct LoadoutButtonState<'w> {
    host_mode: Option<Res<'w, LoadoutHostMode>>,
    ctx: Res<'w, LoadoutStagingContext>,
    local_player: Option<Res<'w, LocalPlayer>>,
    free_agency_gear: Option<Res<'w, DevFreeAgencyGear>>,
    deploy_in_flight: Option<ResMut<'w, DeployInFlight>>,
    profile: Option<ResMut<'w, PlayerProfileStore>>,
    reserve_cache: Option<ResMut<'w, crate::systems::LastReportedLockerSnapshot>>,
    banner: ResMut<'w, LoadoutStatusBanner>,
    staged_seed: Option<ResMut<'w, StagedMapSeed>>,
    time: Res<'w, Time>,
    current_difficulty: Option<ResMut<'w, CurrentDifficulty>>,
    auto_join: Option<ResMut<'w, MissionAutoJoinArmed>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_loadout_buttons(
    mut commands: Commands,
    q_btns: Query<(Entity, &Interaction, &LoadoutAction), Changed<Interaction>>,
    mut last_pressed: Local<Option<Entity>>,
    mut state: LoadoutButtonState,
    q_lobby: Query<&LobbyInfo>,
    q_phase: Query<&ServerGamePhase, With<LobbyInfo>>,
    q_manifest: Query<&LobbyVanManifest>,
    mut writers: LoadoutMessageWriters,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
    mut next_lobby_screen: ResMut<NextState<LobbyScreen>>,
) {
    let is_lobby = state.host_mode.as_deref().is_some_and(|m| m.is_lobby);
    let active_difficulty = resolve_active_difficulty(is_lobby, &state.ctx, q_lobby.single().ok());
    let manifest = q_manifest.single().ok();
    let server_phase = q_phase.single().ok();
    let local_uuid = state.local_player.as_deref().map(|lp| lp.uuid);
    let bank = state.profile.as_deref().map_or(0, |p| p.progression.bank);

    for (entity, interaction, action) in q_btns.iter() {
        match *interaction {
            Interaction::None => {
                if *last_pressed == Some(entity) {
                    *last_pressed = None;
                }
            }
            Interaction::Hovered => {
                if *last_pressed == Some(entity) {
                    // Mouse released over the same button after clicking — do not replay hover SFX.
                    *last_pressed = None;
                    continue;
                }
                if is_action_enabled(
                    *action,
                    bank,
                    state.ctx.required_deposit.max(0),
                    server_phase,
                    manifest,
                    state.profile.as_deref(),
                    local_uuid,
                    active_difficulty,
                    state.free_agency_gear.is_some(),
                ) {
                    FlatAudio::play_ui(&mut commands, SOUND_HOVER, 0.11);
                }
            }
            Interaction::Pressed => {
                *last_pressed = Some(entity);
                match *action {
                    LoadoutAction::Buy(kind) => {
                        let Some(profile) = state.profile.as_mut() else {
                            continue;
                        };
                        match try_buy_gear(profile, kind) {
                            Ok(price) => {
                                if let Err(e) = profile.persist() {
                                    error!("Failed to persist gear purchase: {:?}", e);
                                }
                                writers.ev_snapshot.write(ReportLockerSnapshot {
                                    locker_counts: build_locker_snapshot(profile),
                                });
                                state.banner.info(format!(
                                    "Purchased {} for ${}.",
                                    gear_display_name(kind),
                                    format_commas(price)
                                ));
                                FlatAudio::play_ui(&mut commands, SOUND_BUY, 0.50);
                            }
                            Err(msg) => {
                                state.banner.error(msg);
                                FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.45);
                            }
                        }
                    }
                    LoadoutAction::Stake(kind) => {
                        if let (Some(profile), Some(lp), Some(manifest)) = (
                            state.profile.as_deref(),
                            state.local_player.as_deref(),
                            manifest,
                        ) {
                            if !can_request_stake(profile, manifest, lp.uuid, kind) {
                                state.banner.error(format!(
                                    "Cannot stake {}: check Locker count and Van cap.",
                                    gear_display_name(kind)
                                ));
                                FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.45);
                                continue;
                            }
                            if state.free_agency_gear.is_none() {
                                let reserve = profile.progression.insurance_reserve.max(0);
                                let load_cap = uncareer_core::economy::covered_loadout_cap(reserve);
                                let pledged_val =
                                    player_pledged_gear_value(Some(manifest), Some(lp.uuid));
                                let price = gear_price(kind).unwrap_or(0);
                                if pledged_val + price > load_cap {
                                    state.banner.error(format!(
                                    "Insured Gear cap exceeded (${} / ${}). Top up Insurance Reserve to stake {}.",
                                    format_commas(pledged_val + price),
                                    format_commas(load_cap),
                                    gear_display_name(kind)
                                ));
                                    FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.45);
                                    continue;
                                }
                            }
                        }
                        writers.ev_stake.write(RequestStakeGear { kind });
                        state.banner.clear();
                        FlatAudio::play_ui(&mut commands, SOUND_CLICK, 0.45);
                    }
                    LoadoutAction::Unstash(kind) => {
                        let pledged = match (manifest, local_uuid) {
                            (Some(m), Some(uid)) => manifest_player_pledged(m, uid, kind),
                            _ => 0,
                        };
                        if pledged == 0 {
                            FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.35);
                            continue;
                        }
                        writers.ev_unstash.write(RequestUnstashGear { kind });
                        state.banner.clear();
                        FlatAudio::play_ui(&mut commands, SOUND_CLICK, 0.45);
                    }
                    LoadoutAction::FundRequired => {
                        let Some(profile) = state.profile.as_mut() else {
                            continue;
                        };
                        let required = state.ctx.required_deposit.max(0);
                        let shortfall =
                            (required - profile.progression.insurance_reserve.max(0)).max(0);
                        let transferred = profile.progression.top_up_insurance_reserve(shortfall);
                        if transferred > 0 {
                            if let Err(e) = profile.persist() {
                                error!("Failed to persist reserve top-up: {:?}", e);
                            }
                            let reserve = profile.progression.insurance_reserve.max(0);
                            if let Some(cache) = state.reserve_cache.as_mut() {
                                cache.insurance_reserve = Some(reserve);
                            }
                            writers.ev_reserve.write(
                                unreplicon_core::messages::ReportInsuranceReserve {
                                    insurance_reserve: reserve,
                                },
                            );
                            state.banner.info(format!(
                                "Transferred ${} from Bank to Insurance Reserve.",
                                format_commas(transferred)
                            ));
                            FlatAudio::play_ui(&mut commands, SOUND_BUY, 0.45);
                        } else {
                            state
                                .banner
                                .error("Cannot fund Reserve: check Bank balance and Reserve cap.");
                            FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.40);
                        }
                    }
                    LoadoutAction::TopUpReserve50 => {
                        let Some(profile) = state.profile.as_mut() else {
                            continue;
                        };
                        let transferred = profile.progression.top_up_insurance_reserve(50);
                        if transferred > 0 {
                            if let Err(e) = profile.persist() {
                                error!("Failed to persist reserve top-up: {:?}", e);
                            }
                            let reserve = profile.progression.insurance_reserve.max(0);
                            if let Some(cache) = state.reserve_cache.as_mut() {
                                cache.insurance_reserve = Some(reserve);
                            }
                            writers.ev_reserve.write(
                                unreplicon_core::messages::ReportInsuranceReserve {
                                    insurance_reserve: reserve,
                                },
                            );
                            state.banner.info(format!(
                                "Topped up Insurance Reserve by ${}.",
                                format_commas(transferred)
                            ));
                            FlatAudio::play_ui(&mut commands, SOUND_BUY, 0.45);
                        } else if profile.progression.reserve_headroom() <= 0 {
                            state
                                .banner
                                .error("Insurance Reserve is already at policy cap.");
                            FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.40);
                        } else {
                            state
                                .banner
                                .error("Insufficient Bank balance to top up Reserve.");
                            FlatAudio::play_ui(&mut commands, SOUND_ERROR, 0.40);
                        }
                    }
                    LoadoutAction::AutoPackRequired => {
                        writers.ev_autopack.write(RequestAutoPackRequired);
                        state
                            .banner
                            .info("Auto-packed missing required evidence tools from your Locker.");
                        FlatAudio::play_ui(&mut commands, SOUND_CLICK, 0.45);
                    }
                    LoadoutAction::RemoveMyGear => {
                        writers.ev_clear.write(RequestClearMyStakedGear);
                        state.banner.info("Removed your staged gear from the Van.");
                        FlatAudio::play_ui(&mut commands, SOUND_CLICK, 0.45);
                    }
                    LoadoutAction::DeployMission => {
                        try_deploy_mission(
                            &mut commands,
                            is_lobby,
                            &state.ctx,
                            active_difficulty,
                            state.free_agency_gear.as_deref(),
                            server_phase,
                            manifest,
                            state.deploy_in_flight.as_deref_mut(),
                            state.profile.as_deref_mut(),
                            state.reserve_cache.as_deref_mut(),
                            &mut state.banner,
                            state.staged_seed.as_deref_mut(),
                            &state.time,
                            state.current_difficulty.as_deref_mut(),
                            state.auto_join.as_deref_mut(),
                            &mut writers,
                            &mut next_ui_state,
                        );
                    }
                    LoadoutAction::Back => {
                        if state.deploy_in_flight.as_deref().is_some_and(|f| f.0) {
                            continue;
                        }
                        FlatAudio::play_ui(&mut commands, SOUND_CLICK, 0.45);
                        if is_lobby {
                            next_lobby_screen.set(LobbyScreen::Main);
                        } else {
                            next_ui_state.set(state.ctx.return_state);
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_loadout_keyboard(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: LoadoutButtonState,
    q_lobby: Query<&LobbyInfo>,
    q_phase: Query<&ServerGamePhase, With<LobbyInfo>>,
    q_manifest: Query<&LobbyVanManifest>,
    mut writers: LoadoutMessageWriters,
    mut next_ui_state: ResMut<NextState<UIContextState>>,
    mut next_lobby_screen: ResMut<NextState<LobbyScreen>>,
) {
    let is_lobby = state.host_mode.as_deref().is_some_and(|m| m.is_lobby);
    if keys.just_pressed(KeyCode::Escape) {
        if state.deploy_in_flight.as_deref().is_some_and(|f| f.0) {
            return;
        }
        FlatAudio::play_ui(&mut commands, SOUND_CLICK, 0.45);
        if is_lobby {
            next_lobby_screen.set(LobbyScreen::Main);
        } else {
            next_ui_state.set(state.ctx.return_state);
        }
        return;
    }

    if !is_lobby
        && state.ctx.mode == LoadoutStagingMode::SoloPreLaunch
        && (keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter))
    {
        let active_difficulty =
            resolve_active_difficulty(is_lobby, &state.ctx, q_lobby.single().ok());
        try_deploy_mission(
            &mut commands,
            is_lobby,
            &state.ctx,
            active_difficulty,
            state.free_agency_gear.as_deref(),
            q_phase.single().ok(),
            q_manifest.single().ok(),
            state.deploy_in_flight.as_deref_mut(),
            state.profile.as_deref_mut(),
            state.reserve_cache.as_deref_mut(),
            &mut state.banner,
            state.staged_seed.as_deref_mut(),
            &state.time,
            state.current_difficulty.as_deref_mut(),
            state.auto_join.as_deref_mut(),
            &mut writers,
            &mut next_ui_state,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn is_action_enabled(
    action: LoadoutAction,
    bank: i64,
    required_coverage: i64,
    server_phase: Option<&ServerGamePhase>,
    manifest: Option<&LobbyVanManifest>,
    profile: Option<&PlayerProfileStore>,
    local_uuid: Option<uuid::Uuid>,
    active_difficulty: Difficulty,
    has_free_agency: bool,
) -> bool {
    match action {
        LoadoutAction::Buy(kind) => gear_price(kind).is_some_and(|price| bank >= price),
        LoadoutAction::Unstash(kind) => match (manifest, local_uuid) {
            (Some(m), Some(uid)) => manifest_player_pledged(m, uid, kind) > 0,
            _ => false,
        },
        LoadoutAction::Stake(kind) => {
            let cap = gear_max_per_van(kind);
            let van_total = manifest
                .map(|m| manifest_total_for_kind(m, kind))
                .unwrap_or(0);
            let owned = profile
                .and_then(|p| p.gear_locker.get(&kind).copied())
                .unwrap_or(0);
            let pledged = match (manifest, local_uuid) {
                (Some(m), Some(uid)) => manifest_player_pledged(m, uid, kind),
                _ => 0,
            };
            let reserve = profile.map_or(0, |p| p.progression.insurance_reserve.max(0));
            let load_cap = uncareer_core::economy::covered_loadout_cap(reserve);
            let pledged_val = player_pledged_gear_value(manifest, local_uuid);
            let price = gear_price(kind).unwrap_or(0);
            let fits_cap = has_free_agency || pledged_val + price <= load_cap;
            owned > pledged && van_total < cap && fits_cap
        }
        LoadoutAction::FundRequired => {
            let Some(p) = profile else {
                return false;
            };
            let reserve = p.progression.insurance_reserve.max(0);
            required_coverage > reserve && p.progression.reserve_headroom() > 0 && bank > 0
        }
        LoadoutAction::TopUpReserve50 => {
            let Some(p) = profile else {
                return false;
            };
            p.progression.reserve_headroom() > 0 && bank > 0
        }
        LoadoutAction::DeployMission => {
            let reserve_ok = has_free_agency
                || profile.is_none_or(|p| p.progression.insurance_reserve >= required_coverage);
            reserve_ok
                && is_deploy_phase_ready(server_phase, manifest, active_difficulty, has_free_agency)
        }
        LoadoutAction::AutoPackRequired | LoadoutAction::RemoveMyGear | LoadoutAction::Back => true,
    }
}

fn resolve_active_difficulty(
    is_lobby: bool,
    ctx: &LoadoutStagingContext,
    lobby: Option<&LobbyInfo>,
) -> Difficulty {
    if is_lobby
        && let Some(lobby) = lobby
        && let Ok(d) = Difficulty::from_str(&lobby.selected_difficulty)
    {
        return d;
    }
    ctx.difficulty
}

#[derive(SystemParam)]
pub(crate) struct LoadoutRefreshCtx<'w> {
    host_mode: Option<Res<'w, LoadoutHostMode>>,
    ctx: Res<'w, LoadoutStagingContext>,
    banner: Res<'w, LoadoutStatusBanner>,
    profile: Option<Res<'w, PlayerProfileStore>>,
    local_player: Option<Res<'w, LocalPlayer>>,
    free_agency_gear: Option<Res<'w, DevFreeAgencyGear>>,
    menu_assets: Option<Res<'w, MenuAssets>>,
    last_fp: Option<ResMut<'w, LastRenderedLoadoutFingerprint>>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn refresh_loadout_ui(
    mut commands: Commands,
    mut refresh_ctx: LoadoutRefreshCtx,
    q_lobby: Query<&LobbyInfo>,
    q_phase: Query<&ServerGamePhase, With<LobbyInfo>>,
    q_manifest: Query<&LobbyVanManifest>,
    mut q_bank: Query<
        &mut Text,
        (
            With<BankText>,
            Without<LevelText>,
            Without<ReadinessText>,
            Without<BannerText>,
        ),
    >,
    mut q_level: Query<
        &mut Text,
        (
            With<LevelText>,
            Without<BankText>,
            Without<ReadinessText>,
            Without<BannerText>,
        ),
    >,
    mut q_ready: Query<
        (&mut Text, &mut TextColor),
        (
            With<ReadinessText>,
            Without<BankText>,
            Without<LevelText>,
            Without<BannerText>,
        ),
    >,
    mut q_banner: Query<
        (&mut Text, &mut TextColor),
        (
            With<BannerText>,
            Without<BankText>,
            Without<LevelText>,
            Without<ReadinessText>,
        ),
    >,
    mut q_owned: Query<
        (&RowOwnedText, &mut Text),
        (
            Without<BankText>,
            Without<LevelText>,
            Without<ReadinessText>,
            Without<BannerText>,
            Without<RowVanText>,
        ),
    >,
    mut q_van: Query<
        (&RowVanText, &mut Text, &mut TextColor),
        (
            Without<BankText>,
            Without<LevelText>,
            Without<ReadinessText>,
            Without<BannerText>,
            Without<RowOwnedText>,
        ),
    >,
    q_pips: Query<(Entity, &RowPipsContainer, Option<&Children>)>,
    q_legend: Query<(Entity, Option<&Children>), With<LegendContainer>>,
    mut q_btns: Query<(
        &LoadoutAction,
        &Interaction,
        &mut BackgroundColor,
        &mut BorderColor,
        &Children,
        Has<DeployButton>,
    )>,
    mut q_btn_text: Query<
        (Option<&mut Text>, &mut TextColor),
        (
            Without<BankText>,
            Without<LevelText>,
            Without<ReadinessText>,
            Without<BannerText>,
            Without<RowOwnedText>,
            Without<RowVanText>,
        ),
    >,
) {
    let is_lobby = refresh_ctx.host_mode.as_deref().is_some_and(|m| m.is_lobby);
    let show_staking = is_lobby || refresh_ctx.ctx.mode == LoadoutStagingMode::SoloPreLaunch;
    let lobby = q_lobby.single().ok();
    let server_phase = q_phase.single().ok();
    let manifest = q_manifest.single().ok();
    let active_difficulty = resolve_active_difficulty(is_lobby, &refresh_ctx.ctx, lobby);
    let required = required_evidence_tools(active_difficulty);
    let has_free_agency = refresh_ctx.free_agency_gear.is_some();
    let bank = refresh_ctx
        .profile
        .as_deref()
        .map_or(0, |p| p.progression.bank);
    let reserve = refresh_ctx
        .profile
        .as_deref()
        .map_or(0, |p| p.progression.insurance_reserve.max(0));
    let reserve_cap = refresh_ctx
        .profile
        .as_deref()
        .map_or(500, |p| p.progression.max_insurance_reserve());
    let loadout_cap = uncareer_core::economy::covered_loadout_cap(reserve);
    let level = refresh_ctx
        .profile
        .as_deref()
        .map_or(1, |p| p.progression.player_level);
    let local_uuid = refresh_ctx.local_player.as_deref().map(|lp| lp.uuid);
    let pledged_val = player_pledged_gear_value(manifest, local_uuid);
    let required_coverage = refresh_ctx.ctx.required_deposit.max(0);

    for mut t in q_bank.iter_mut() {
        t.0 = format!("Bank: ${}", format_commas(bank));
    }
    for mut t in q_level.iter_mut() {
        t.0 = format!(
            "Reserve: ${} / ${}\nInsured Gear: ${} / ${}\nLevel {level}",
            format_commas(reserve),
            format_commas(reserve_cap),
            format_commas(pledged_val),
            format_commas(loadout_cap),
        );
    }

    if !show_staking {
        for (mut t, _) in q_ready.iter_mut() {
            t.0.clear();
        }
    } else if has_free_agency {
        for (mut t, mut c) in q_ready.iter_mut() {
            t.0 = "Van Readiness: Free Agency Gear [OK]".to_string();
            c.0 = COLOR_GOOD;
        }
    } else if let Some(manifest) = manifest {
        let (present, total, missing) = manifest_readiness_summary(active_difficulty, manifest);
        for (mut t, mut c) in q_ready.iter_mut() {
            if missing.is_empty() {
                t.0 = format!("Van Readiness: {present}/{total} Required [OK]");
                c.0 = COLOR_GOOD;
            } else {
                t.0 = format!("Van Readiness: {present}/{total} Required");
                c.0 = COLOR_AMBER;
            }
        }
    }

    for (mut t, mut c) in q_banner.iter_mut() {
        t.0 = refresh_ctx.banner.message.clone().unwrap_or_default();
        c.0 = if refresh_ctx.banner.is_error {
            COLOR_BAD
        } else {
            COLOR_GOOD
        };
    }

    let local_uuid = refresh_ctx.local_player.as_deref().map(|lp| lp.uuid);
    for (row, mut t) in q_owned.iter_mut() {
        let owned = refresh_ctx
            .profile
            .as_deref()
            .and_then(|p| p.gear_locker.get(&row.0).copied())
            .unwrap_or(0);
        let pledged = if show_staking {
            match (manifest, local_uuid) {
                (Some(m), Some(uid)) => manifest_player_pledged(m, uid, row.0),
                _ => 0,
            }
        } else {
            0
        };
        if pledged > 0 {
            t.0 = format!("Owned: {owned} ({pledged} staged)");
        } else {
            t.0 = format!("Owned: {owned}");
        }
    }

    for (row, mut t, mut c) in q_van.iter_mut() {
        if !show_staking {
            t.0.clear();
            continue;
        }
        let cap = gear_max_per_van(row.0);
        let in_van = manifest
            .map(|m| manifest_total_for_kind(m, row.0))
            .unwrap_or(0);
        let loaner_count = manifest
            .map(|m| m.loaners.iter().filter(|&&k| k == row.0).count() as u32)
            .unwrap_or(0);
        let is_req = required.contains(&row.0);
        let loaner_suffix = if loaner_count > 0 {
            format!(" ({loaner_count} Loaner)")
        } else {
            String::new()
        };
        let req_suffix = if is_req { " [REQ]" } else { "" };
        t.0 = format!("Van: {in_van}/{cap}{loaner_suffix}{req_suffix}");
        c.0 = if is_req && in_van == 0 && !has_free_agency {
            COLOR_BAD
        } else if in_van > 0 {
            COLOR_GOOD
        } else {
            COLOR_MUTED
        };
    }

    // Hover / pressed / disabled styling for EVERY button
    let reserve_shortfall = (required_coverage - reserve).max(0);
    let can_fully_fund_shortfall = reserve_shortfall > 0 && required_coverage <= reserve_cap;
    for (action, interaction, mut bg, mut border, children, is_deploy) in q_btns.iter_mut() {
        let enabled = is_action_enabled(
            *action,
            bank,
            required_coverage,
            server_phase,
            manifest,
            refresh_ctx.profile.as_deref(),
            local_uuid,
            active_difficulty,
            has_free_agency,
        );
        let highlight_fund_amber =
            matches!(action, LoadoutAction::FundRequired) && enabled && can_fully_fund_shortfall;
        let (next_bg, next_border, next_tc) = if !enabled {
            (BG_BTN_DISABLED, BORDER_SUBTLE, COLOR_MUTED)
        } else if is_deploy {
            match *interaction {
                Interaction::Pressed => (BG_BTN_PRIMARY_PRESS, BORDER_AMBER, COLOR_TEXT),
                Interaction::Hovered => (BG_BTN_PRIMARY_HOVER, BORDER_AMBER, COLOR_TEXT),
                Interaction::None => (BG_BTN_PRIMARY, BORDER_SUBTLE, COLOR_TEXT),
            }
        } else if highlight_fund_amber {
            match *interaction {
                Interaction::Pressed => (BG_BTN_PRIMARY_PRESS, BORDER_AMBER, COLOR_TEXT),
                Interaction::Hovered => (BG_BTN_PRIMARY_HOVER, BORDER_AMBER, COLOR_TEXT),
                Interaction::None => (BG_BTN_PRIMARY, BORDER_AMBER, COLOR_TEXT),
            }
        } else if matches!(action, LoadoutAction::Back) {
            match *interaction {
                Interaction::Pressed => (BG_BTN_BACK_PRESS, BORDER_AMBER, COLOR_TEXT),
                Interaction::Hovered => (BG_BTN_BACK_HOVER, BORDER_RED, COLOR_TEXT),
                Interaction::None => (BG_BTN_BACK, BORDER_RED, COLOR_TEXT),
            }
        } else {
            match *interaction {
                Interaction::Pressed => (BG_BTN_PRESS, BORDER_AMBER, COLOR_TEXT),
                Interaction::Hovered => (BG_BTN_HOVER, BORDER_CYAN, COLOR_TEXT),
                Interaction::None => (BG_BTN, BORDER_SUBTLE, COLOR_TEXT),
            }
        };
        bg.0 = next_bg;
        *border = BorderColor::all(next_border);
        let fund_label = if matches!(action, LoadoutAction::FundRequired) {
            Some(if reserve_shortfall > 0 {
                format!("Fund Required (+${})", format_commas(reserve_shortfall))
            } else {
                "Fund Required".to_string()
            })
        } else {
            None
        };
        for child in children.iter() {
            if let Ok((maybe_text, mut text_color)) = q_btn_text.get_mut(child) {
                text_color.0 = next_tc;
                if let (Some(label), Some(mut text)) = (fund_label.as_ref(), maybe_text)
                    && text.0 != *label
                {
                    text.0 = label.clone();
                }
            }
        }
    }

    // M-6: Dirty-check Legend + Pips fingerprint so we only rebuild when data changes.
    let current_fp = compute_loadout_fingerprint(local_uuid, lobby, manifest);
    let needs_rebuild = refresh_ctx
        .last_fp
        .as_deref()
        .is_none_or(|fp| fp.0 != Some(current_fp));
    if !needs_rebuild {
        return;
    }
    if let Some(fp) = refresh_ctx.last_fp.as_mut() {
        fp.0 = Some(current_fp);
    }

    // Populate Squad / Ownership Color Legend in left sidebar
    if show_staking
        && let Some(menu_assets) = refresh_ctx.menu_assets.as_deref()
        && let Ok((legend_ent, children)) = q_legend.single()
    {
        if let Some(children) = children {
            for child in children.iter() {
                commands.entity(child).despawn();
            }
        }
        commands.entity(legend_ent).with_children(|legend| {
            let spawn_swatch = |p: &mut ChildSpawnerCommands, color: Color, label: String| {
                p.spawn(Node {
                    flex_direction: FlexDirection::Row,
                    column_gap: Val::Px(8.0 * UI_SCALE),
                    align_items: AlignItems::Center,
                    ..default()
                })
                .with_children(|row| {
                    row.spawn((
                        Node {
                            width: Val::Px(10.0 * UI_SCALE),
                            height: Val::Px(10.0 * UI_SCALE),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BackgroundColor(color),
                    ));
                    row.spawn((
                        Text::new(label),
                        TextFont {
                            font: menu_assets.font_titillium_regular.clone(),
                            font_size: 13.5 * FONT_SCALE,
                            ..default()
                        },
                        TextColor(COLOR_SUBTITLE),
                    ));
                });
            };

            if let Some(lobby) = lobby {
                for player in &lobby.players {
                    let name = player
                        .nickname
                        .clone()
                        .unwrap_or_else(|| "Agent".to_string());
                    let label = if Some(player.player_uuid) == local_uuid {
                        format!("You ({name})")
                    } else {
                        name
                    };
                    spawn_swatch(
                        legend,
                        player_color(player.tint_color_index as usize),
                        label,
                    );
                }
            } else {
                spawn_swatch(legend, player_color(0), "You".to_string());
            }
            spawn_swatch(legend, COLOR_LOANER, "Agency Loaner".to_string());
        });
    }

    // Populate aligned ownership pips inside each row's Van column
    if show_staking && let Some(manifest) = manifest {
        for (container_ent, row, children) in q_pips.iter() {
            if let Some(children) = children {
                for child in children.iter() {
                    commands.entity(child).despawn();
                }
            }
            let loaner_count = manifest.loaners.iter().filter(|&&k| k == row.0).count();
            commands.entity(container_ent).with_children(|p| {
                for _ in 0..loaner_count {
                    p.spawn((
                        Node {
                            width: Val::Px(9.0 * UI_SCALE),
                            height: Val::Px(9.0 * UI_SCALE),
                            ..default()
                        },
                        BackgroundColor(COLOR_LOANER),
                    ));
                }
                for pledge in manifest.pledges.iter().filter(|pl| pl.kind == row.0) {
                    let tint = lobby
                        .and_then(|l| {
                            l.players
                                .iter()
                                .find(|pl| pl.player_uuid == pledge.owner_uuid)
                        })
                        .map_or(0, |pl| pl.tint_color_index);
                    p.spawn((
                        Node {
                            width: Val::Px(9.0 * UI_SCALE),
                            height: Val::Px(9.0 * UI_SCALE),
                            ..default()
                        },
                        BackgroundColor(player_color(tint as usize)),
                    ));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unprofile_core::profile::PlayerProfileData;

    #[test]
    fn required_coverage_uses_base_contract_term_without_risk_tier_surcharge() {
        let mut profile = PlayerProfileData::default();
        profile.progression.insurer_risk_tier = 3;
        profile.progression.bank = 5000;
        profile.progression.insurance_reserve = 400;
        let store = PlayerProfileStore::in_memory(profile);

        let ctx = LoadoutStagingContext {
            mode: LoadoutStagingMode::SoloPreLaunch,
            map_filepath: "maps/test.tmx".to_string(),
            map_display_name: "Test Map".to_string(),
            difficulty: Difficulty::TutorialChapter1,
            required_deposit: 400,
            return_state: UIContextState::MissionSelect,
        };

        assert_eq!(effective_deposit_for_ctx(&ctx, Some(&store)), 400);
        assert_eq!(uncareer_core::economy::covered_loadout_cap(400), 1800);
    }

    #[test]
    fn h5_auto_pack_waits_until_manifest_matches_target_difficulty() {
        let mut app = App::new();
        app.insert_resource(AutoPackOnEntryPending(true));
        app.insert_resource(LoadoutStagingContext {
            mode: LoadoutStagingMode::SoloPreLaunch,
            difficulty: Difficulty::TutorialChapter3,
            ..default()
        });
        let mut profile = PlayerProfileData::default();
        profile.gear_locker.insert(GearKind::Recorder, 1);
        app.insert_resource(PlayerProfileStore::in_memory(profile));
        app.add_message::<RequestAutoPackRequired>();
        app.add_systems(Update, handle_auto_pack_on_entry);

        // Stale manifest from previous contract (TutorialChapter1).
        let lobby_ent = app
            .world_mut()
            .spawn((
                LobbyInfo::default(),
                ServerGamePhase::Lobby,
                LobbyVanManifest {
                    difficulty_id: Difficulty::TutorialChapter1.to_string(),
                    loaners: vec![],
                    pledges: vec![],
                },
            ))
            .id();

        app.update();
        assert!(
            app.world().resource::<AutoPackOnEntryPending>().0,
            "stale manifest must not consume AutoPackOnEntryPending"
        );
        assert_eq!(
            app.world()
                .resource::<Messages<RequestAutoPackRequired>>()
                .len(),
            0
        );

        // Server updates manifest to TutorialChapter3 -> now auto-pack fires once.
        app.world_mut()
            .get_mut::<LobbyVanManifest>(lobby_ent)
            .unwrap()
            .difficulty_id = Difficulty::TutorialChapter3.to_string();
        app.update();
        assert!(!app.world().resource::<AutoPackOnEntryPending>().0);
        assert_eq!(
            app.world()
                .resource::<Messages<RequestAutoPackRequired>>()
                .len(),
            1
        );
    }

    #[test]
    fn r1_concluding_to_lobby_resends_difficulty_once_and_delays_autopack() {
        let mut app = App::new();
        app.insert_resource(DifficultySyncState {
            pending: true,
            sent_while_in_lobby: false,
        });
        app.insert_resource(AutoPackOnEntryPending(true));
        app.insert_resource(LoadoutStagingContext {
            mode: LoadoutStagingMode::SoloPreLaunch,
            difficulty: Difficulty::TutorialChapter3,
            ..default()
        });
        let mut profile = PlayerProfileData::default();
        profile.gear_locker.insert(GearKind::Recorder, 1);
        app.insert_resource(PlayerProfileStore::in_memory(profile));
        app.add_message::<RequestSelectDifficulty>();
        app.add_message::<RequestAutoPackRequired>();
        app.add_systems(
            Update,
            (handle_difficulty_sync_on_entry, handle_auto_pack_on_entry).chain(),
        );

        let ent = app
            .world_mut()
            .spawn((
                LobbyInfo::default(),
                ServerGamePhase::Concluding,
                LobbyVanManifest {
                    difficulty_id: Difficulty::TutorialChapter1.to_string(),
                    loaners: vec![],
                    pledges: vec![],
                },
            ))
            .id();

        // While Concluding: neither RequestSelectDifficulty nor AutoPack fires, flags stay pending.
        app.update();
        assert_eq!(
            app.world()
                .resource::<Messages<RequestSelectDifficulty>>()
                .len(),
            0
        );
        assert!(app.world().resource::<DifficultySyncState>().pending);
        assert!(app.world().resource::<AutoPackOnEntryPending>().0);

        // Transition to Lobby with stale manifest: RequestSelectDifficulty sent once; auto-pack still waits.
        *app.world_mut().get_mut::<ServerGamePhase>(ent).unwrap() = ServerGamePhase::Lobby;
        app.update();
        app.update(); // second frame must NOT spam RequestSelectDifficulty
        assert_eq!(
            app.world()
                .resource::<Messages<RequestSelectDifficulty>>()
                .len(),
            1
        );
        assert!(app.world().resource::<AutoPackOnEntryPending>().0);

        // Server updates manifest to TutorialChapter3 -> both sync & auto-pack complete.
        app.world_mut()
            .get_mut::<LobbyVanManifest>(ent)
            .unwrap()
            .difficulty_id = Difficulty::TutorialChapter3.to_string();
        app.update();
        assert!(!app.world().resource::<DifficultySyncState>().pending);
        assert!(!app.world().resource::<AutoPackOnEntryPending>().0);
        assert_eq!(
            app.world()
                .resource::<Messages<RequestAutoPackRequired>>()
                .len(),
            1
        );
    }

    #[test]
    fn r4_back_and_escape_ignored_while_deploy_in_flight() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.insert_state(UIContextState::LoadoutStaging);
        app.init_state::<LobbyScreen>();
        app.init_resource::<LoadoutStatusBanner>();
        app.insert_resource(DeployInFlight(true));
        app.insert_resource(LoadoutStagingContext {
            mode: LoadoutStagingMode::SoloPreLaunch,
            return_state: UIContextState::MissionSelect,
            ..default()
        });
        app.add_message::<ReportLockerSnapshot>();
        app.add_message::<unreplicon_core::messages::ReportInsuranceReserve>();
        app.add_message::<RequestStakeGear>();
        app.add_message::<RequestUnstashGear>();
        app.add_message::<RequestClearMyStakedGear>();
        app.add_message::<RequestAutoPackRequired>();
        app.add_message::<RequestSelectDifficulty>();
        app.add_message::<RequestSelectMap>();
        app.add_message::<RequestStartMission>();
        app.insert_resource(ButtonInput::<KeyCode>::default());
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.world_mut()
            .spawn((Interaction::Pressed, LoadoutAction::Back));
        app.add_systems(Update, (handle_loadout_keyboard, handle_loadout_buttons));

        app.update();
        app.update();

        assert_eq!(
            *app.world().resource::<State<UIContextState>>().get(),
            UIContextState::LoadoutStaging
        );
    }

    #[test]
    fn m8_deploy_in_flight_prevents_double_deduct_and_duplicate_start() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.insert_state(UIContextState::LoadoutStaging);
        app.init_state::<LobbyScreen>();
        app.init_resource::<LoadoutStatusBanner>();
        app.init_resource::<DeployInFlight>();
        app.insert_resource(LoadoutStagingContext {
            mode: LoadoutStagingMode::SoloPreLaunch,
            map_filepath: "maps/test.tmx".to_string(),
            map_display_name: "Test".to_string(),
            difficulty: Difficulty::TutorialChapter1,
            required_deposit: 100,
            return_state: UIContextState::MissionSelect,
        });
        app.insert_resource(DevFreeAgencyGear);
        let mut profile = PlayerProfileData::default();
        profile.progression.bank = 1000;
        profile.progression.insurance_reserve = 100;
        app.insert_resource(PlayerProfileStore::in_memory(profile));
        app.add_message::<ReportLockerSnapshot>();
        app.add_message::<unreplicon_core::messages::ReportInsuranceReserve>();
        app.add_message::<RequestStakeGear>();
        app.add_message::<RequestUnstashGear>();
        app.add_message::<RequestClearMyStakedGear>();
        app.add_message::<RequestAutoPackRequired>();
        app.add_message::<RequestSelectDifficulty>();
        app.add_message::<RequestSelectMap>();
        app.add_message::<RequestStartMission>();
        app.world_mut().spawn((
            LobbyInfo::default(),
            ServerGamePhase::Lobby,
            LobbyVanManifest {
                difficulty_id: Difficulty::TutorialChapter1.to_string(),
                loaners: vec![],
                pledges: vec![],
            },
        ));

        let mut sys = app.add_systems(
            Update,
            (handle_loadout_keyboard, handle_loadout_buttons).chain(),
        );
        let _ = &mut sys;

        app.world_mut()
            .insert_resource(ButtonInput::<KeyCode>::default());
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Enter);
        let btn = app
            .world_mut()
            .spawn((Interaction::Pressed, LoadoutAction::DeployMission))
            .id();
        let _ = btn;

        app.update();

        assert!(app.world().resource::<DeployInFlight>().0);
        assert_eq!(
            app.world()
                .resource::<Messages<RequestStartMission>>()
                .len(),
            1
        );
        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .bank,
            1000
        );
        assert_eq!(
            app.world()
                .resource::<PlayerProfileStore>()
                .progression
                .insurance_reserve,
            100
        );
    }
}
