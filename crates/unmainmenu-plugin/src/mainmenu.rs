#[cfg(not(target_arch = "wasm32"))]
use bevy::app::AppExit;
use bevy::prelude::*;
use uncommon_app_core::platform::plt::VERSION;
use uncommon_states_core::UIContextState;
use unmaphub_core::states::MapHubState;
use unmenu_core::assets::MenuAssets;
use unmenu_core::components::MenuItemInteractive;
use unmenu_core::components::MenuUI;
use unmenu_core::events::MenuItemClicked;
use unmenu_core::mission_select::{CurrentMissionSelectMode, MissionSelectMode};
use unmenu_core::templates;
use unprofile_core::store::{PlayerProfileStore, ProfileRecoveryNotice};
use unreplicon_core::resources::DisconnectRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Component)]
pub(crate) enum MenuID {
    Campaign,
    CustomMission,
    GearShop,
    MultiplayerLobby,
    Hub,
    Manual,
    Settings,
    Disconnect,
    #[cfg(not(target_arch = "wasm32"))]
    Quit,
}

impl std::fmt::Display for MenuID {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match &self {
            MenuID::Campaign => "Campaign",
            MenuID::CustomMission => "Custom Mission",
            MenuID::GearShop => "Equipment Shop",
            MenuID::MultiplayerLobby => "Multiplayer Lobby",
            MenuID::Hub => "Play Online",
            MenuID::Manual => "Manual",
            MenuID::Settings => "Settings",
            MenuID::Disconnect => "Disconnect from Server",
            #[cfg(not(target_arch = "wasm32"))]
            MenuID::Quit => "Quit",
        };
        f.write_str(text)
    }
}

#[derive(Component, Debug)]
pub(crate) struct MenuUILayout;

#[derive(Component, Debug)]
pub(crate) struct UpgradeNotificationBanner;

#[derive(Component, Debug)]
pub(crate) struct ProfileRecoveryBanner;

#[derive(Component, Debug)]
pub(crate) struct DismissProfileRecoveryButton;

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(OnEnter(UIContextState::MainMenu), setup)
        .add_systems(
            Update,
            (
                watch_connection_state,
                setup_ui.run_if(menu_ui_is_missing),
                menu_event,
                update_hub_button_availability,
                update_upgrade_notification,
                update_profile_recovery_notice,
                handle_dismiss_profile_recovery,
            )
                .chain()
                .run_if(in_state(UIContextState::MainMenu)),
        );
}

fn menu_ui_is_missing(q_ui: Query<(), With<MenuUI>>) -> bool {
    q_ui.is_empty()
}

fn watch_connection_state(
    conn_mode: Option<Res<unreplicon_core::resources::ClientConnectionMode>>,
    mut last_state: Local<Option<unreplicon_core::resources::ClientConnectionMode>>,
    q_ui: Query<Entity, With<MenuUI>>,
    mut commands: Commands,
) {
    let current_state = conn_mode
        .map(|m| *m)
        .unwrap_or(unreplicon_core::resources::ClientConnectionMode::Solo);
    if last_state.is_none() {
        *last_state = Some(current_state);
        return;
    }
    if Some(current_state) != *last_state {
        for entity in q_ui.iter() {
            commands.entity(entity).despawn();
        }
        *last_state = Some(current_state);
    }
}

pub(crate) fn setup(mut player_profile: ResMut<PlayerProfileStore>) {
    // Ensure player level is updated based on XP when main menu loads;
    // only persist when level actually changed so entering MainMenu doesn't bump revision unnecessarily.
    let before_level = player_profile.progression.player_level;
    player_profile.progression.update_level();
    if player_profile.progression.player_level != before_level
        && let Err(e) = player_profile.persist()
    {
        error!("Failed to persist PlayerProfileData: {:?}", e);
    }

    debug!("Main menu camera setup and player level updated");
}

pub(crate) fn setup_ui(
    mut commands: Commands,
    menu_assets: Res<MenuAssets>,
    player_profile: Res<PlayerProfileStore>,
    conn_mode: Option<Res<unreplicon_core::resources::ClientConnectionMode>>,
) {
    let mode = conn_mode
        .map(|m| *m)
        .unwrap_or(unreplicon_core::resources::ClientConnectionMode::Solo);

    let mut menu_items = match mode {
        unreplicon_core::resources::ClientConnectionMode::RemoteJoin => {
            // Hub Client / --join: can go to the lobby, or disconnect back to Solo.
            vec![
                (
                    MenuID::MultiplayerLobby,
                    MenuID::MultiplayerLobby.to_string(),
                ),
                (MenuID::Disconnect, MenuID::Disconnect.to_string()),
            ]
        }
        unreplicon_core::resources::ClientConnectionMode::PeerHost => {
            // Native --peer-host: show lobby entry.
            vec![(
                MenuID::MultiplayerLobby,
                MenuID::MultiplayerLobby.to_string(),
            )]
        }
        unreplicon_core::resources::ClientConnectionMode::Solo => {
            // Solo (EmbeddedServer over MemorySocket): full single-player menu + Play Online.
            vec![
                (MenuID::Campaign, MenuID::Campaign.to_string()),
                (MenuID::CustomMission, MenuID::CustomMission.to_string()),
                (MenuID::GearShop, MenuID::GearShop.to_string()),
                (MenuID::Hub, MenuID::Hub.to_string()),
            ]
        }
    };

    menu_items.extend(vec![
        (MenuID::Manual, MenuID::Manual.to_string()),
        (MenuID::Settings, MenuID::Settings.to_string()),
        #[cfg(not(target_arch = "wasm32"))]
        (MenuID::Quit, MenuID::Quit.to_string()),
    ]);

    debug!("Setting up main menu with items: {:?}", menu_items);

    // Create standard menu layout using templates
    let root_entity = commands
        .spawn(Node {
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            position_type: PositionType::Absolute,
            ..default()
        })
        .insert(MenuUI)
        .id();

    // Call create_standard_menu_layout directly with commands, not with parent
    let menu_layout_entity = templates::create_standard_menu_layout(
        &mut commands,
        &menu_assets,
        &menu_items,
        0,
        Some(format!(
            "Unhaunter {}    |    [Up]/[Down]: Change    |    [Enter]: Select",
            VERSION
        )),
        MenuUILayout,
    );

    // Parent the menu layout to our root entity
    commands.entity(root_entity).add_child(menu_layout_entity);

    // Add the persistent player status bar as a child of root_entity
    commands.entity(root_entity).with_children(|parent| {
        templates::create_player_status_bar(parent, &menu_assets, &player_profile);
    });
    // Add upgrade notification banner
    commands.entity(root_entity).with_children(|parent| {
        parent
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(20.0 * uncommon_app_core::platform::plt::UI_SCALE),
                    left: Val::Px(600.0 * uncommon_app_core::platform::plt::UI_SCALE),
                    right: Val::Px(20.0 * uncommon_app_core::platform::plt::UI_SCALE),
                    padding: UiRect::all(Val::Px(
                        10.0 * uncommon_app_core::platform::plt::UI_SCALE,
                    )),
                    ..default()
                },
                UpgradeNotificationBanner,
                Visibility::Hidden,
            ))
            .with_children(|parent| {
                parent.spawn((
                    Text::new(""),
                    TextFont {
                        font: menu_assets.font_kode_bold.clone(),
                        font_size: 18.0 * uncommon_app_core::platform::plt::FONT_SCALE,
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ));
            });
    });

    debug!("Main menu created with root entity: {:?}", root_entity);
}

pub(crate) fn menu_event(
    mut click_events: MessageReader<MenuItemClicked>,
    #[cfg(not(target_arch = "wasm32"))] mut exit: MessageWriter<AppExit>,
    mut next_app_state: ResMut<NextState<UIContextState>>,
    mut next_map_hub_state: ResMut<NextState<MapHubState>>,
    mut current_mission_select_mode: ResMut<CurrentMissionSelectMode>,
    mut loadout_ctx: ResMut<unloadout_plugin::plugin::LoadoutStagingContext>,
    menu_items: Query<(&MenuID, &MenuItemInteractive)>,
    mut ev_disconnect: MessageWriter<DisconnectRequest>,
    hub_status: Res<unhub_plugin::hub_client::HubStatus>,
) {
    for ev in click_events.read() {
        if ev.state != UIContextState::MainMenu {
            warn!("MenuItemClicked event received in state: {:?}", ev.state);
            continue;
        }
        // Find the MenuID associated with the clicked item's identifier
        if let Some((menu_id, _)) = menu_items
            .iter()
            .find(|(_, interactive)| interactive.identifier == ev.pos)
        {
            match menu_id {
                MenuID::Campaign => {
                    // Set the mission select mode to Campaign
                    current_mission_select_mode.0 = MissionSelectMode::Campaign;
                    // Transition to the unified mission selection state
                    next_app_state.set(UIContextState::MissionSelect);
                    info!("Transitioning to MissionSelect state (for Campaign)");
                }
                MenuID::CustomMission => {
                    // For custom missions, we go to difficulty selection first
                    next_app_state.set(UIContextState::MapHub);
                    next_map_hub_state.set(MapHubState::DifficultySelection);
                    info!("Transitioning to MapHub/DifficultySelection state (for Custom Mission)");
                }
                MenuID::GearShop => {
                    *loadout_ctx = unloadout_plugin::plugin::LoadoutStagingContext {
                        mode: unloadout_plugin::plugin::LoadoutStagingMode::ShopOnly,
                        return_state: UIContextState::MainMenu,
                        ..default()
                    };
                    next_app_state.set(UIContextState::LoadoutStaging);
                    info!("Transitioning to LoadoutStaging (Equipment Shop)");
                }
                MenuID::MultiplayerLobby => {
                    next_app_state.set(UIContextState::Lobby);
                    info!("Transitioning to Lobby state");
                }
                MenuID::Hub => {
                    if hub_status.is_online {
                        next_app_state.set(UIContextState::Hub);
                        info!("Transitioning to Hub state");
                    } else {
                        warn!("Hub clicked but HubStatus is offline.");
                    }
                }
                MenuID::Manual => {
                    next_app_state.set(UIContextState::UserManual);
                    info!("Transitioning to UserManual state");
                }
                MenuID::Settings => {
                    next_app_state.set(UIContextState::SettingsMenu);
                    info!("Transitioning to SettingsMenu state");
                }
                MenuID::Disconnect => {
                    ev_disconnect.write(DisconnectRequest);
                    // The actual teardown happens in unreplicon-plugin/connection.rs.
                    // Transition back to MainMenu so setup_ui re-runs and shows the offline menu.
                    next_app_state.set(UIContextState::MainMenu);
                    info!("DisconnectRequest sent; transitioning to MainMenu");
                }
                #[cfg(not(target_arch = "wasm32"))]
                MenuID::Quit => {
                    info!("Sending AppExit event");
                    exit.write(AppExit::default());
                }
            }
        } else {
            warn!("Clicked menu item identifier {} not found in query", ev.pos);
        }
    }
}

pub(crate) fn update_upgrade_notification(
    hub_connection_status: Res<unhub_plugin::hub_client::HubConnectionStatus>,
    q_banner: Query<&Children, With<UpgradeNotificationBanner>>,
    mut q_text: Query<&mut Text>,
    mut q_text_color: Query<&mut TextColor>,
    mut q_visibility: Query<&mut Visibility, With<UpgradeNotificationBanner>>,
) {
    use unhub_client::protocol::MultiplayerStatus;

    let mut banner_visible = false;
    let mut banner_text = String::new();

    if let Some(ref status) = hub_connection_status.status {
        match status {
            MultiplayerStatus::UpdateAvailable => {
                if let Some(ref version) = hub_connection_status.upgrade_version {
                    banner_text = format!("Update available: v{}", version);
                    banner_visible = true;
                }
            }
            MultiplayerStatus::UpdateRecommended => {
                banner_text =
                    "Major update available. Update to play with more players.".to_string();
                banner_visible = true;
            }
            MultiplayerStatus::Unsupported => {
                banner_text =
                    "Version unsupported. Download the latest version to play online.".to_string();
                banner_visible = true;
            }
            MultiplayerStatus::Conflict => {
                banner_text = "UUID Conflict: Another instance is running. Re-launch the game if this persists.".to_string();
                banner_visible = true;
            }
            MultiplayerStatus::UpToDate => {
                banner_visible = false;
            }
        }
    }

    // Update visibility
    for mut vis in q_visibility.iter_mut() {
        *vis = if banner_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    // Update text and color
    for children in q_banner.iter() {
        for child in children.iter() {
            if let Ok(mut text) = q_text.get_mut(child) {
                text.0 = banner_text.clone();
            }
            if let Ok(mut text_color) = q_text_color.get_mut(child) {
                text_color.0 = Color::srgb(1.0, 0.5, 0.0); // Orange
            }
        }
    }
}

pub(crate) fn update_hub_button_availability(
    hub_status: Res<unhub_plugin::hub_client::HubStatus>,
    hub_connection_status: Res<unhub_plugin::hub_client::HubConnectionStatus>,
    q_button: Query<(Entity, &MenuID, Option<&Button>, &Children), With<MenuItemInteractive>>,
    mut q_text: Query<&mut TextColor>,
    mut commands: Commands,
) {
    use unhub_client::protocol::MultiplayerStatus;

    for (entity, menu_id, button_opt, children) in q_button.iter() {
        if *menu_id == MenuID::Hub {
            let is_disabled = hub_connection_status
                .status
                .map(|s| {
                    matches!(
                        s,
                        MultiplayerStatus::Unsupported | MultiplayerStatus::Conflict
                    )
                })
                .unwrap_or(false);

            let should_be_enabled = hub_status.is_online && !is_disabled;

            if should_be_enabled && button_opt.is_none() {
                // Was offline or unsupported, now online and supported -> re-enable
                commands
                    .entity(entity)
                    .insert(Button)
                    .insert(Interaction::None);

                for child in children.iter() {
                    if let Ok(mut text_color) = q_text.get_mut(child) {
                        text_color.0 = unmenu_core::colors::MENU_ITEM_COLOR_OFF;
                    }
                }
            } else if !should_be_enabled && button_opt.is_some() {
                // Was enabled, now offline or unsupported -> disable
                commands
                    .entity(entity)
                    .remove::<Button>()
                    .remove::<Interaction>();
            }

            // Continuously force the color if it is offline or unsupported so that unmenu-plugin's frame delay doesn't override it.
            if !should_be_enabled {
                let color = if is_disabled {
                    unmenu_core::colors::MENU_ITEM_COLOR_OFF.with_alpha(0.5)
                } else {
                    unmenu_core::colors::MENU_ITEM_COLOR_OFF.with_alpha(0.3)
                };
                for child in children.iter() {
                    if let Ok(mut text_color) = q_text.get_mut(child) {
                        text_color.0 = color;
                    }
                }
            }
        }
    }
}

fn update_profile_recovery_notice(
    mut commands: Commands,
    notice: Option<Res<ProfileRecoveryNotice>>,
    q_banner: Query<Entity, With<ProfileRecoveryBanner>>,
    q_menu_ui: Query<Entity, With<MenuUI>>,
) {
    let Some(notice) = notice else {
        for entity in &q_banner {
            commands.entity(entity).despawn();
        }
        return;
    };

    if !q_banner.is_empty() {
        return;
    }
    let Some(root) = q_menu_ui.iter().next() else {
        return;
    };

    let message = match notice.as_ref() {
        ProfileRecoveryNotice::RestoredFromBackup {
            backup_location,
            quarantine_location,
        } => format!(
            "Save recovery: unreadable profile preserved at {quarantine_location}. Restored from backup ({backup_location})."
        ),
        ProfileRecoveryNotice::ResetAfterCorruption {
            quarantine_location,
            reason,
        } => format!(
            "Save recovery: unreadable profile ({reason}) preserved at {quarantine_location}. Started with a fresh profile."
        ),
    };

    let banner = commands
        .spawn((
            ProfileRecoveryBanner,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(14.0),
                right: Val::Px(14.0),
                max_width: Val::Px(420.0),
                padding: UiRect::all(Val::Px(10.0)),
                row_gap: Val::Px(6.0),
                flex_direction: FlexDirection::Column,
                border: UiRect::all(Val::Px(1.5)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.18, 0.12, 0.03, 0.94)),
            BorderColor::all(Color::srgb(0.95, 0.68, 0.18)),
            ZIndex(200),
        ))
        .with_children(|parent| {
            parent.spawn((
                Text::new(message),
                TextFont {
                    font_size: 13.0,
                    ..default()
                },
                TextColor(Color::srgb(1.0, 0.90, 0.65)),
            ));
            parent
                .spawn((
                    Button,
                    DismissProfileRecoveryButton,
                    Node {
                        align_self: AlignSelf::FlexEnd,
                        padding: UiRect::axes(Val::Px(10.0), Val::Px(4.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.32, 0.22, 0.05, 0.95)),
                    BorderColor::all(Color::srgb(0.95, 0.68, 0.18)),
                ))
                .with_children(|btn| {
                    btn.spawn((
                        Text::new("Dismiss"),
                        TextFont {
                            font_size: 12.0,
                            ..default()
                        },
                        TextColor(Color::srgb(1.0, 0.92, 0.72)),
                    ));
                });
        })
        .id();

    commands.entity(root).add_child(banner);
}

fn handle_dismiss_profile_recovery(
    mut commands: Commands,
    q_dismiss: Query<&Interaction, (Changed<Interaction>, With<DismissProfileRecoveryButton>)>,
) {
    if q_dismiss.iter().any(|i| *i == Interaction::Pressed) {
        commands.remove_resource::<ProfileRecoveryNotice>();
    }
}
