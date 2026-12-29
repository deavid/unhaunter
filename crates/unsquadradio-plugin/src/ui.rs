use bevy::prelude::*;
use unaudiospatial_core::components::FlatAudio;
use unboard_core::resources::roomdb::RoomTopology;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uncommon_states_core::UIContextState;
use uninput_core::components::PlayerInput;
use uninput_core::resources::MissionInputFocus;
use uninput_core::states::InGameUiState;
use unplayer_core::colors::player_color;
use unplayer_core::components::{MainPlayer, PlayerSprite};
use unspatial_core::position::Position;
use unsquadradio_core::{
    ClientRadioMessage, RadioCallout, RecentSquadRadioLog, SQUAD_RADIO_MAX_VISIBLE_LINES,
    ServerRadioBroadcast, SquadRadioUiState,
};
use untruck_core::components::in_truck::InTruck;

const FONT_VICTOR_SEMIBOLD_PATH: &str = "fonts/victor_mono/static/VictorMono-SemiBold.ttf";
const FONT_CHAKRA_REGULAR_PATH: &str = "fonts/chakra_petch/ChakraPetch-Regular.ttf";
const SQUAD_RADIO_SOUND_PATH: &str = "sounds/radio-on-zzt.ogg";
const SQUAD_RADIO_SOUND_VOLUME: f32 = 0.18;
const LOG_PANEL_RUNNING_BG: Color = Color::srgba(0.04, 0.06, 0.09, 0.76);
const LOG_PANEL_TRUCK_BG: Color = Color::srgba(0.03, 0.05, 0.08, 0.95);

const CALLOUT_KEYS: [(KeyCode, KeyCode); 6] = [
    (KeyCode::Digit1, KeyCode::Numpad1),
    (KeyCode::Digit2, KeyCode::Numpad2),
    (KeyCode::Digit3, KeyCode::Numpad3),
    (KeyCode::Digit4, KeyCode::Numpad4),
    (KeyCode::Digit5, KeyCode::Numpad5),
    (KeyCode::Digit6, KeyCode::Numpad6),
];

#[derive(Resource, Debug, Clone)]
struct SquadRadioAssets {
    font_victor_semibold: Handle<Font>,
    font_chakra_regular: Handle<Font>,
}

#[derive(Component, Debug)]
struct SquadRadioUiRoot;

#[derive(Component, Debug)]
struct SquadRadioLogPanel;

#[derive(Component, Debug)]
struct SquadRadioLogRow(usize);

#[derive(Component, Debug)]
struct SquadRadioLogBody(usize);

#[derive(Component, Debug)]
struct SquadRadioStripPanel;

#[derive(Component, Debug)]
struct SquadRadioCalloutButton(usize);

fn resolve_player_room(
    pos: Option<&Position>,
    in_truck: bool,
    room_topology: Option<&RoomTopology>,
) -> String {
    if in_truck {
        return "Van".to_string();
    }
    pos.and_then(|p| {
        room_topology.and_then(|rt| rt.room_tiles.get(&p.to_board_position()).cloned())
    })
    .unwrap_or_else(|| "outside".to_string())
}

fn apply_running_root_layout(node: &mut Node) {
    node.left = Val::Px(12.0 * UI_SCALE);
    node.right = Val::Auto;
    node.top = Val::Px(64.0 * UI_SCALE);
    node.bottom = Val::Auto;
    node.max_width = Val::Px(420.0 * UI_SCALE);
    node.align_items = AlignItems::Default;
}

fn apply_truck_root_layout(node: &mut Node) {
    // Center within the middle column clear of TruckUI's left Sanity/Sensors column,
    // right Activity/Exit Truck/End Mission column, top tabs, and bottom CCTV selector bar
    // (13% clears the ~38px bar + padding + TruckUI bottom margin across 720p-1440p).
    node.left = Val::Percent(24.0);
    node.right = Val::Percent(24.0);
    node.top = Val::Auto;
    node.bottom = Val::Percent(13.0);
    node.max_width = Val::Auto;
    node.align_items = AlignItems::Center;
}

fn setup_squad_radio_ui(
    mut commands: Commands,
    asset_server: Option<Res<AssetServer>>,
    existing_assets: Option<Res<SquadRadioAssets>>,
    in_game_state: Option<Res<State<InGameUiState>>>,
) {
    let (font_victor_semibold, font_chakra_regular) = if let Some(assets) = existing_assets {
        (
            assets.font_victor_semibold.clone(),
            assets.font_chakra_regular.clone(),
        )
    } else if let Some(asset_server) = asset_server {
        let assets = SquadRadioAssets {
            font_victor_semibold: asset_server.load(FONT_VICTOR_SEMIBOLD_PATH),
            font_chakra_regular: asset_server.load(FONT_CHAKRA_REGULAR_PATH),
        };
        let handles = (
            assets.font_victor_semibold.clone(),
            assets.font_chakra_regular.clone(),
        );
        commands.insert_resource(assets);
        handles
    } else {
        (Handle::default(), Handle::default())
    };

    let mut root_node = Node {
        position_type: PositionType::Absolute,
        flex_direction: FlexDirection::Column,
        row_gap: Val::Px(6.0 * UI_SCALE),
        ..default()
    };
    let (root_vis, log_panel_bg) = match in_game_state.as_deref().map(|s| *s.get()) {
        Some(InGameUiState::Truck) => {
            apply_truck_root_layout(&mut root_node);
            (Visibility::Visible, LOG_PANEL_TRUCK_BG)
        }
        Some(InGameUiState::Pause | InGameUiState::NpcHelp) => {
            apply_running_root_layout(&mut root_node);
            (Visibility::Hidden, LOG_PANEL_RUNNING_BG)
        }
        Some(InGameUiState::Running) | None => {
            apply_running_root_layout(&mut root_node);
            (Visibility::Visible, LOG_PANEL_RUNNING_BG)
        }
    };

    commands
        .spawn((
            SquadRadioUiRoot,
            root_node,
            root_vis,
            Pickable::IGNORE,
            ZIndex(110),
        ))
        .with_children(|root| {
            // Corner squad radio log (hidden when empty)
            root.spawn((
                SquadRadioLogPanel,
                BackgroundColor(log_panel_bg),
                BorderColor::all(Color::srgba(0.28, 0.42, 0.52, 0.65)),
                Pickable::IGNORE,
                Node {
                    display: Display::None,
                    max_width: Val::Px(420.0 * UI_SCALE),
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(3.0 * UI_SCALE),
                    padding: UiRect::axes(Val::Px(8.0 * UI_SCALE), Val::Px(6.0 * UI_SCALE)),
                    border: UiRect::all(Val::Px(1.0 * UI_SCALE)),
                    border_radius: BorderRadius::all(Val::Px(4.0 * UI_SCALE)),
                    ..default()
                },
            ))
            .with_children(|panel| {
                for idx in 0..SQUAD_RADIO_MAX_VISIBLE_LINES {
                    panel
                        .spawn((
                            SquadRadioLogRow(idx),
                            Text::new(""),
                            TextFont {
                                font: font_victor_semibold.clone(),
                                font_size: 13.5 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(Color::WHITE),
                            Pickable::IGNORE,
                            Node {
                                display: Display::None,
                                ..default()
                            },
                        ))
                        .with_child((
                            SquadRadioLogBody(idx),
                            TextSpan::new(""),
                            TextFont {
                                font: font_chakra_regular.clone(),
                                font_size: 14.0 * FONT_SCALE,
                                ..default()
                            },
                            TextColor(Color::srgba(0.92, 0.95, 0.98, 1.0)),
                        ));
                }
            });

            // [T] Quick-callout strip (hidden unless menu_open)
            root.spawn((
                SquadRadioStripPanel,
                Visibility::Hidden,
                BackgroundColor(Color::srgba(0.05, 0.08, 0.12, 0.92)),
                BorderColor::all(Color::srgba(0.36, 0.56, 0.68, 0.88)),
                Node {
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(3.0 * UI_SCALE),
                    padding: UiRect::all(Val::Px(6.0 * UI_SCALE)),
                    border: UiRect::all(Val::Px(1.5 * UI_SCALE)),
                    border_radius: BorderRadius::all(Val::Px(5.0 * UI_SCALE)),
                    ..default()
                },
            ))
            .with_children(|strip| {
                strip.spawn((
                    Text::new("SQUAD RADIO [1-6] · [T]/[Esc] Close"),
                    TextFont {
                        font: font_chakra_regular.clone(),
                        font_size: 12.5 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(Color::srgba(0.74, 0.86, 0.94, 0.95)),
                    Pickable::IGNORE,
                    Node {
                        margin: UiRect::bottom(Val::Px(2.0 * UI_SCALE)),
                        ..default()
                    },
                ));

                for (idx, callout) in RadioCallout::ALL.iter().enumerate() {
                    strip
                        .spawn((
                            SquadRadioCalloutButton(idx),
                            Button,
                            Interaction::default(),
                            Pickable::default(),
                            BackgroundColor(Color::srgba(0.09, 0.13, 0.18, 0.92)),
                            BorderColor::all(Color::srgba(0.26, 0.38, 0.48, 0.72)),
                            Node {
                                padding: UiRect::axes(
                                    Val::Px(8.0 * UI_SCALE),
                                    Val::Px(4.0 * UI_SCALE),
                                ),
                                border: UiRect::all(Val::Px(1.0 * UI_SCALE)),
                                border_radius: BorderRadius::all(Val::Px(3.0 * UI_SCALE)),
                                ..default()
                            },
                        ))
                        .with_children(|btn| {
                            btn.spawn((
                                Text::new(format!("[{}] {}", idx + 1, callout.short_label())),
                                TextFont {
                                    font: font_chakra_regular.clone(),
                                    font_size: 13.5 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(Color::srgba(0.90, 0.94, 0.98, 0.98)),
                                Pickable::IGNORE,
                            ));
                        });
                }
            });
        });
}

fn cleanup_squad_radio_ui(
    mut commands: Commands,
    q_root: Query<Entity, With<SquadRadioUiRoot>>,
    mut log: ResMut<RecentSquadRadioLog>,
    mut ui_state: ResMut<SquadRadioUiState>,
) {
    for entity in &q_root {
        commands.entity(entity).despawn();
    }
    log.clear();
    *ui_state = SquadRadioUiState::default();
}

fn close_strip_state_and_panel(
    ui_state: &mut SquadRadioUiState,
    q_strip: &mut Query<
        (&mut Visibility, &mut Node),
        (With<SquadRadioStripPanel>, Without<SquadRadioUiRoot>),
    >,
) {
    ui_state.menu_open = false;
    ui_state.prev_pressed = [false; 6];
    for (mut vis, mut node) in q_strip.iter_mut() {
        *vis = Visibility::Hidden;
        node.display = Display::None;
    }
}

#[allow(clippy::type_complexity)]
fn close_squad_radio_strip(
    mut ui_state: ResMut<SquadRadioUiState>,
    mut q_strip: Query<
        (&mut Visibility, &mut Node),
        (With<SquadRadioStripPanel>, Without<SquadRadioUiRoot>),
    >,
) {
    close_strip_state_and_panel(&mut ui_state, &mut q_strip);
}

#[allow(clippy::type_complexity)]
fn hide_squad_radio_ui(
    mut q_root: Query<&mut Visibility, (With<SquadRadioUiRoot>, Without<SquadRadioStripPanel>)>,
    mut q_strip: Query<
        (&mut Visibility, &mut Node),
        (With<SquadRadioStripPanel>, Without<SquadRadioUiRoot>),
    >,
    mut ui_state: ResMut<SquadRadioUiState>,
) {
    close_strip_state_and_panel(&mut ui_state, &mut q_strip);
    for mut vis in &mut q_root {
        *vis = Visibility::Hidden;
    }
}

#[allow(clippy::type_complexity)]
fn enter_running_squad_radio_ui(
    mut q_root: Query<
        (&mut Visibility, &mut Node),
        (With<SquadRadioUiRoot>, Without<SquadRadioLogPanel>),
    >,
    mut q_log_panel: Query<
        &mut BackgroundColor,
        (With<SquadRadioLogPanel>, Without<SquadRadioUiRoot>),
    >,
) {
    for (mut vis, mut node) in &mut q_root {
        *vis = Visibility::Visible;
        apply_running_root_layout(&mut node);
    }
    for mut bg in &mut q_log_panel {
        bg.0 = LOG_PANEL_RUNNING_BG;
    }
}

#[allow(clippy::type_complexity)]
fn enter_truck_squad_radio_ui(
    mut q_root: Query<
        (&mut Visibility, &mut Node),
        (
            With<SquadRadioUiRoot>,
            Without<SquadRadioStripPanel>,
            Without<SquadRadioLogPanel>,
        ),
    >,
    mut q_strip: Query<
        (&mut Visibility, &mut Node),
        (With<SquadRadioStripPanel>, Without<SquadRadioUiRoot>),
    >,
    mut q_log_panel: Query<
        &mut BackgroundColor,
        (
            With<SquadRadioLogPanel>,
            Without<SquadRadioUiRoot>,
            Without<SquadRadioStripPanel>,
        ),
    >,
    mut ui_state: ResMut<SquadRadioUiState>,
) {
    close_strip_state_and_panel(&mut ui_state, &mut q_strip);
    for (mut vis, mut node) in &mut q_root {
        *vis = Visibility::Visible;
        apply_truck_root_layout(&mut node);
    }
    for mut bg in &mut q_log_panel {
        bg.0 = LOG_PANEL_TRUCK_BG;
    }
}

#[allow(clippy::too_many_arguments)]
fn squad_radio_input_system(
    focus: Res<MissionInputFocus>,
    in_game_state: Option<Res<State<InGameUiState>>>,
    keyboard_input: Option<Res<ButtonInput<KeyCode>>>,
    room_topology: Option<Res<RoomTopology>>,
    mut ui_state: ResMut<SquadRadioUiState>,
    mut q_player: Query<
        (&mut PlayerInput, Option<&Position>, Has<InTruck>),
        (With<PlayerSprite>, With<MainPlayer>),
    >,
    q_buttons: Query<(&SquadRadioCalloutButton, &Interaction)>,
    mut writer_radio: MessageWriter<ClientRadioMessage>,
) {
    ui_state.escape_consumed_frame = false;

    let is_running = in_game_state
        .as_deref()
        .is_some_and(|s| *s.get() == InGameUiState::Running);
    if !focus.has_focus || !is_running {
        ui_state.menu_open = false;
        ui_state.prev_pressed = [false; 6];
        ui_state.suppressed_belt_hold = [false; 4];
        return;
    }

    // Clear latched belt-hold suppressions once the corresponding key is released;
    // keep suppressing while held so a digit consumed by the radio never triggers a
    // belt deploy on subsequent frames.
    for idx in 0..4 {
        if ui_state.suppressed_belt_hold[idx] {
            let still_held = q_player.iter().any(|(pi, _, _)| pi.belt_hold[idx]);
            if still_held {
                for (mut player_input, _, _) in &mut q_player {
                    player_input.belt_hold[idx] = false;
                    player_input.belt_tap[idx] = false;
                }
            } else {
                ui_state.suppressed_belt_hold[idx] = false;
            }
        }
    }

    if keyboard_input
        .as_deref()
        .is_some_and(|k| k.just_pressed(KeyCode::KeyT))
    {
        ui_state.menu_open = !ui_state.menu_open;
        ui_state.prev_pressed = [false; 6];
    }

    if !ui_state.menu_open {
        ui_state.prev_pressed = [false; 6];
        return;
    }

    for (mut player_input, _, _) in &mut q_player {
        player_input.belt_tap = [false; 4];
        player_input.belt_hold = [false; 4];
    }

    if keyboard_input
        .as_deref()
        .is_some_and(|k| k.just_pressed(KeyCode::Escape))
    {
        ui_state.menu_open = false;
        ui_state.escape_consumed_frame = true;
        ui_state.prev_pressed = [false; 6];
        return;
    }

    let mut chosen_idx: Option<usize> = None;

    if let Some(kb) = keyboard_input.as_deref() {
        for (idx, &(digit, numpad)) in CALLOUT_KEYS.iter().enumerate() {
            if kb.just_pressed(digit) || kb.just_pressed(numpad) {
                chosen_idx = Some(idx);
                break;
            }
        }
    }

    for (btn, interaction) in &q_buttons {
        if btn.0 >= RadioCallout::ALL.len() {
            continue;
        }
        let pressed = *interaction == Interaction::Pressed;
        if pressed && !ui_state.prev_pressed[btn.0] && chosen_idx.is_none() {
            chosen_idx = Some(btn.0);
        }
        ui_state.prev_pressed[btn.0] = pressed;
    }

    let Some(idx) = chosen_idx else {
        return;
    };

    let callout = RadioCallout::ALL[idx];
    let room = q_player
        .iter()
        .next()
        .map(|(_, pos, in_truck)| resolve_player_room(pos, in_truck, room_topology.as_deref()))
        .unwrap_or_else(|| "outside".to_string());
    let text = callout.format_message(Some(room.as_str()));

    writer_radio.write(ClientRadioMessage {
        callout: Some(callout),
        room: Some(room),
        text,
    });

    ui_state.menu_open = false;
    ui_state.prev_pressed = [false; 6];
    if idx < 4 {
        ui_state.suppressed_belt_hold[idx] = true;
        for (mut player_input, _, _) in &mut q_player {
            player_input.belt_hold[idx] = false;
            player_input.belt_tap[idx] = false;
        }
    }
}

fn receive_squad_radio_broadcasts(
    mut commands: Commands,
    mut reader: MessageReader<ServerRadioBroadcast>,
    mut log: ResMut<RecentSquadRadioLog>,
) {
    let mut received_any = false;
    for msg in reader.read() {
        log.push(msg.clone());
        received_any = true;
    }
    if received_any {
        FlatAudio::play_ui(
            &mut commands,
            SQUAD_RADIO_SOUND_PATH,
            SQUAD_RADIO_SOUND_VOLUME,
        );
    }
}

#[allow(clippy::type_complexity)]
fn tick_and_render_squad_radio_log(
    time: Res<Time>,
    mut log: ResMut<RecentSquadRadioLog>,
    mut q_panel: Query<
        &mut Node,
        (
            With<SquadRadioLogPanel>,
            Without<SquadRadioLogRow>,
            Without<SquadRadioStripPanel>,
        ),
    >,
    mut q_rows: Query<
        (&SquadRadioLogRow, &mut Text, &mut TextColor, &mut Node),
        (
            Without<SquadRadioLogPanel>,
            Without<SquadRadioLogBody>,
            Without<SquadRadioStripPanel>,
        ),
    >,
    mut q_bodies: Query<
        (&SquadRadioLogBody, &mut TextSpan, &mut TextColor),
        (Without<SquadRadioLogRow>, Without<SquadRadioLogPanel>),
    >,
) {
    log.tick(time.delta_secs());

    for mut panel_node in &mut q_panel {
        panel_node.display = if log.entries.is_empty() {
            Display::None
        } else {
            Display::Flex
        };
    }

    for (row, mut sender_text, mut sender_color, mut row_node) in &mut q_rows {
        if let Some(entry) = log.entries.get(row.0) {
            let alpha = entry.alpha();
            row_node.display = Display::Flex;
            sender_text.0 = format!("[{}]: ", entry.sender_name);
            sender_color.0 = player_color(entry.sender_tint as usize).with_alpha(alpha);
        } else {
            row_node.display = Display::None;
            if !sender_text.0.is_empty() {
                sender_text.0.clear();
            }
        }
    }

    for (body, mut span, mut body_color) in &mut q_bodies {
        if let Some(entry) = log.entries.get(body.0) {
            let alpha = entry.alpha();
            if span.0 != entry.text {
                span.0.clone_from(&entry.text);
            }
            body_color.0 = Color::srgba(0.92, 0.95, 0.98, alpha);
        } else if !span.0.is_empty() {
            span.0.clear();
        }
    }
}

fn update_squad_radio_strip_ui(
    ui_state: Res<SquadRadioUiState>,
    in_game_state: Option<Res<State<InGameUiState>>>,
    mut q_strip: Query<(&mut Visibility, &mut Node), With<SquadRadioStripPanel>>,
    mut q_buttons: Query<
        (&Interaction, &mut BackgroundColor),
        (With<SquadRadioCalloutButton>, Without<SquadRadioStripPanel>),
    >,
) {
    let is_running = in_game_state
        .as_deref()
        .is_none_or(|s| *s.get() == InGameUiState::Running);
    let show = ui_state.menu_open && is_running;

    for (mut vis, mut node) in &mut q_strip {
        *vis = if show {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        node.display = if show { Display::Flex } else { Display::None };
    }

    if !show {
        return;
    }

    for (interaction, mut bg) in &mut q_buttons {
        bg.0 = match *interaction {
            Interaction::Pressed => Color::srgba(0.20, 0.30, 0.40, 0.98),
            Interaction::Hovered => Color::srgba(0.14, 0.21, 0.29, 0.95),
            Interaction::None => Color::srgba(0.09, 0.13, 0.18, 0.92),
        };
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<RecentSquadRadioLog>()
        .init_resource::<SquadRadioUiState>()
        .add_systems(OnEnter(UIContextState::InGame), setup_squad_radio_ui)
        .add_systems(OnExit(UIContextState::InGame), cleanup_squad_radio_ui)
        .add_systems(
            OnEnter(InGameUiState::Running),
            enter_running_squad_radio_ui,
        )
        .add_systems(OnExit(InGameUiState::Running), close_squad_radio_strip)
        .add_systems(OnEnter(InGameUiState::Truck), enter_truck_squad_radio_ui)
        .add_systems(OnEnter(InGameUiState::Pause), hide_squad_radio_ui)
        .add_systems(OnEnter(InGameUiState::NpcHelp), hide_squad_radio_ui)
        .add_systems(
            Update,
            squad_radio_input_system
                .in_set(uninput_core::PlayerInputSet)
                .after(uninput_core::PlayerInputCollectSet)
                .run_if(in_state(UIContextState::InGame)),
        )
        .add_systems(
            Update,
            (
                receive_squad_radio_broadcasts,
                tick_and_render_squad_radio_log,
                update_squad_radio_strip_ui,
            )
                .chain()
                .run_if(in_state(UIContextState::InGame)),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_player_room_prefers_van_then_topology_then_outside() {
        let mut topology = RoomTopology::default();
        let pos = Position {
            x: 3.0,
            y: 4.0,
            z: 0.0,
            visual_priority: 0.0,
        };
        topology
            .room_tiles
            .insert(pos.to_board_position(), "Foyer".to_string());

        assert_eq!(
            resolve_player_room(Some(&pos), true, Some(&topology)),
            "Van"
        );
        assert_eq!(
            resolve_player_room(Some(&pos), false, Some(&topology)),
            "Foyer"
        );
        let outside_pos = Position {
            x: 20.0,
            y: 20.0,
            z: 0.0,
            visual_priority: 0.0,
        };
        assert_eq!(
            resolve_player_room(Some(&outside_pos), false, Some(&topology)),
            "outside"
        );
        assert_eq!(resolve_player_room(None, false, Some(&topology)), "outside");
    }

    #[test]
    fn squad_radio_strip_toggle_suppresses_belt_tap_and_emits_callout() {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.init_state::<InGameUiState>();
        app.insert_resource(MissionInputFocus { has_focus: true });
        app.init_resource::<ButtonInput<KeyCode>>();
        app.init_resource::<SquadRadioUiState>();
        app.add_message::<ClientRadioMessage>();

        let mut topology = RoomTopology::default();
        let pos = Position {
            x: 2.0,
            y: 2.0,
            z: 0.0,
            visual_priority: 0.0,
        };
        topology
            .room_tiles
            .insert(pos.to_board_position(), "Kitchen".to_string());
        app.insert_resource(topology);

        let player_ent = app
            .world_mut()
            .spawn((
                MainPlayer,
                PlayerSprite::default(),
                PlayerInput {
                    belt_tap: [true, false, false, false],
                    ..default()
                },
                pos,
            ))
            .id();

        app.add_systems(Update, squad_radio_input_system);

        // Press [T] to open the strip.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyT);
        app.update();

        assert!(app.world().resource::<SquadRadioUiState>().menu_open);
        assert_eq!(
            app.world().get::<PlayerInput>(player_ent).unwrap().belt_tap,
            [false; 4]
        );

        // Release [T], press [1] to emit BreachHere callout and close strip.
        {
            let mut kb = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            kb.clear_just_pressed(KeyCode::KeyT);
            kb.release(KeyCode::KeyT);
            kb.press(KeyCode::Digit1);
        }
        app.world_mut()
            .get_mut::<PlayerInput>(player_ent)
            .unwrap()
            .belt_hold[0] = true;
        app.update();

        assert!(!app.world().resource::<SquadRadioUiState>().menu_open);
        assert!(
            app.world()
                .resource::<SquadRadioUiState>()
                .suppressed_belt_hold[0]
        );
        assert!(
            !app.world()
                .get::<PlayerInput>(player_ent)
                .unwrap()
                .belt_hold[0]
        );

        let messages = app
            .world()
            .resource::<Messages<ClientRadioMessage>>()
            .iter_current_update_messages()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].callout, Some(RadioCallout::BreachHere));
        assert_eq!(messages[0].room.as_deref(), Some("Kitchen"));
        assert_eq!(messages[0].text, "Breach / activity in Kitchen!");

        // While [1] remains held after closing the strip, belt_hold[0] stays suppressed.
        app.world_mut()
            .get_mut::<PlayerInput>(player_ent)
            .unwrap()
            .belt_hold[0] = true;
        app.update();
        assert!(
            app.world()
                .resource::<SquadRadioUiState>()
                .suppressed_belt_hold[0]
        );
        assert!(
            !app.world()
                .get::<PlayerInput>(player_ent)
                .unwrap()
                .belt_hold[0]
        );

        // Once [1] is released, the latch clears so future holds work normally.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::Digit1);
        app.world_mut()
            .get_mut::<PlayerInput>(player_ent)
            .unwrap()
            .belt_hold[0] = false;
        app.update();
        assert!(
            !app.world()
                .resource::<SquadRadioUiState>()
                .suppressed_belt_hold[0]
        );

        // Subsequent hold of [1] passes through unsuppressed.
        app.world_mut()
            .get_mut::<PlayerInput>(player_ent)
            .unwrap()
            .belt_hold[0] = true;
        app.update();
        assert!(
            app.world()
                .get::<PlayerInput>(player_ent)
                .unwrap()
                .belt_hold[0]
        );
    }

    #[test]
    fn truck_keeps_log_visible_repositions_panel_and_hides_strip_while_pause_hides_log() {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin);
        app.init_state::<UIContextState>();
        app.init_state::<InGameUiState>();
        app.init_resource::<Time>();
        app.insert_resource(MissionInputFocus { has_focus: true });
        app.init_resource::<ButtonInput<KeyCode>>();
        app.add_message::<ClientRadioMessage>();
        app.add_message::<ServerRadioBroadcast>();
        app_setup(&mut app);

        // Enter InGame while in Running state.
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::InGame);
        app.update();

        // Open the [T] callout strip and receive an incoming broadcast.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyT);
        app.world_mut().write_message(ServerRadioBroadcast {
            sender_uuid: Default::default(),
            sender_name: "Vega".to_string(),
            sender_tint: 0,
            callout: Some(RadioCallout::BreachHere),
            room: Some("Foyer".to_string()),
            text: "Breach / activity in Foyer!".to_string(),
        });
        app.update();

        {
            let world = app.world_mut();
            let (root_vis, root_node) = world
                .query_filtered::<(&Visibility, &Node), With<SquadRadioUiRoot>>()
                .single(world)
                .unwrap();
            assert_eq!(*root_vis, Visibility::Visible);
            assert_eq!(root_node.left, Val::Px(12.0 * UI_SCALE));
            assert_eq!(root_node.top, Val::Px(64.0 * UI_SCALE));

            let (log_node, log_bg) = world
                .query_filtered::<(&Node, &BackgroundColor), With<SquadRadioLogPanel>>()
                .single(world)
                .unwrap();
            assert_eq!(log_node.display, Display::Flex);
            assert!((log_bg.0.alpha() - 0.76).abs() < 0.01);

            let (strip_vis, strip_node) = world
                .query_filtered::<(&Visibility, &Node), With<SquadRadioStripPanel>>()
                .single(world)
                .unwrap();
            assert_eq!(*strip_vis, Visibility::Inherited);
            assert_eq!(strip_node.display, Display::Flex);
            assert!(world.resource::<SquadRadioUiState>().menu_open);
        }

        // Release [T], transition into Truck UI.
        {
            let mut kb = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            kb.clear_just_pressed(KeyCode::KeyT);
            kb.release(KeyCode::KeyT);
        }
        app.world_mut()
            .resource_mut::<NextState<InGameUiState>>()
            .set(InGameUiState::Truck);
        app.update();

        {
            let world = app.world_mut();
            let (root_vis, root_node) = world
                .query_filtered::<(&Visibility, &Node), With<SquadRadioUiRoot>>()
                .single(world)
                .unwrap();
            assert_eq!(*root_vis, Visibility::Visible);
            assert_eq!(root_node.left, Val::Percent(24.0));
            assert_eq!(root_node.right, Val::Percent(24.0));
            assert_eq!(root_node.top, Val::Auto);
            assert_eq!(root_node.bottom, Val::Percent(13.0));

            let (log_node, log_bg) = world
                .query_filtered::<(&Node, &BackgroundColor), With<SquadRadioLogPanel>>()
                .single(world)
                .unwrap();
            assert_eq!(log_node.display, Display::Flex);
            assert!(log_bg.0.alpha() >= 0.94);

            let (strip_vis, strip_node) = world
                .query_filtered::<(&Visibility, &Node), With<SquadRadioStripPanel>>()
                .single(world)
                .unwrap();
            assert_eq!(*strip_vis, Visibility::Hidden);
            assert_eq!(strip_node.display, Display::None);
            assert!(!world.resource::<SquadRadioUiState>().menu_open);
        }

        // Pressing [T] inside Truck must keep the callout strip closed and hidden.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyT);
        app.update();
        {
            let world = app.world_mut();
            let (strip_vis, strip_node) = world
                .query_filtered::<(&Visibility, &Node), With<SquadRadioStripPanel>>()
                .single(world)
                .unwrap();
            assert_eq!(*strip_vis, Visibility::Hidden);
            assert_eq!(strip_node.display, Display::None);
            assert!(!world.resource::<SquadRadioUiState>().menu_open);
        }

        // Transitioning to Pause hides the log panel root.
        app.world_mut()
            .resource_mut::<NextState<InGameUiState>>()
            .set(InGameUiState::Pause);
        app.update();
        {
            let world = app.world_mut();
            let root_vis = world
                .query_filtered::<&Visibility, With<SquadRadioUiRoot>>()
                .single(world)
                .unwrap();
            assert_eq!(*root_vis, Visibility::Hidden);
            assert!(!world.resource::<SquadRadioUiState>().menu_open);
        }

        // Returning to Running restores visibility and the in-field corner position.
        app.world_mut()
            .resource_mut::<NextState<InGameUiState>>()
            .set(InGameUiState::Running);
        app.update();
        {
            let world = app.world_mut();
            let (root_vis, root_node) = world
                .query_filtered::<(&Visibility, &Node), With<SquadRadioUiRoot>>()
                .single(world)
                .unwrap();
            assert_eq!(*root_vis, Visibility::Visible);
            assert_eq!(root_node.left, Val::Px(12.0 * UI_SCALE));
            assert_eq!(root_node.right, Val::Auto);
            assert_eq!(root_node.top, Val::Px(64.0 * UI_SCALE));
            assert_eq!(root_node.bottom, Val::Auto);

            let log_bg = world
                .query_filtered::<&BackgroundColor, With<SquadRadioLogPanel>>()
                .single(world)
                .unwrap();
            assert!((log_bg.0.alpha() - 0.76).abs() < 0.01);
        }

        // Exiting InGame (e.g. Summary) cleans up the Squad Radio UI.
        app.world_mut()
            .resource_mut::<NextState<UIContextState>>()
            .set(UIContextState::Summary);
        app.update();
        {
            let world = app.world_mut();
            assert_eq!(
                world
                    .query_filtered::<Entity, With<SquadRadioUiRoot>>()
                    .iter(world)
                    .count(),
                0
            );
        }
    }
}
