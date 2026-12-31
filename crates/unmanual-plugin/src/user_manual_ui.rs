use crate::manual_logic::draw_manual_page;
use crate::resources::manual::{CurrentManualPage, Manual};
use bevy::prelude::*;
use uncommon_app_core::platform::plt::FONT_SCALE;
use uncommon_states_core::UIContextState;
use unmanual_core::assets::ManualAssets;
use unmenu_core::assets::MenuAssets;

#[derive(Component)]
pub(crate) struct ManualCamera;

#[derive(Component)]
pub(crate) struct UserManualUI;

#[derive(Component)]
pub(crate) struct PageContent;

#[derive(Debug, Clone, Copy, Message)]
pub(crate) enum ManualNavigationEvent {
    NextPage,
    PreviousPage,
    Close,
}
pub(crate) fn draw_manual_ui(commands: &mut Commands, ui_assets: &MenuAssets) {
    let button_text_style = TextFont {
        font: ui_assets.font_londrina_light.clone(),
        font_size: 30.0 * FONT_SCALE,
        ..default()
    };

    let prev_button = |button: &mut ChildSpawnerCommands| {
        button
            .spawn(Text::new("Previous"))
            .insert(button_text_style.clone())
            .insert(TextColor(Color::WHITE));
    };
    let continue_button = |button: &mut ChildSpawnerCommands| {
        button
            .spawn(Text::new("Close"))
            .insert(button_text_style.clone())
            .insert(TextColor(Color::WHITE));
    };
    let next_button = |button: &mut ChildSpawnerCommands| {
        button
            .spawn(Text::new("Next"))
            .insert(button_text_style.clone())
            .insert(TextColor(Color::WHITE));
    };

    let nav_buttons = |buttons: &mut ChildSpawnerCommands| {
        // Previous button
        buttons
            .spawn(Button)
            .insert(Node {
                width: Val::Percent(30.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                margin: UiRect::all(Val::Px(5.0)),
                ..default()
            })
            .insert(BackgroundColor(Color::BLACK.with_alpha(0.2)))
            .with_children(prev_button);

        // Close Button
        buttons
            .spawn(Button)
            .insert(Node {
                width: Val::Percent(30.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                margin: UiRect::all(Val::Px(5.0)),
                ..default()
            })
            .insert(BackgroundColor(Color::BLACK.with_alpha(0.2)))
            .with_children(continue_button);

        // Next Button
        buttons
            .spawn(Button)
            .insert(Node {
                width: Val::Percent(30.0),
                height: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                margin: UiRect::all(Val::Px(5.0)),
                ..default()
            })
            .insert(BackgroundColor(Color::BLACK.with_alpha(0.2)))
            .with_children(next_button);
    };
    let page_content = |parent: &mut ChildSpawnerCommands| {
        // Page Content Container
        parent
            .spawn(Node {
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                flex_basis: Val::Percent(100.0),
                ..default()
            })
            .insert(PageContent);

        // Navigation Buttons
        parent
            .spawn(Node {
                width: Val::Percent(90.0),
                height: Val::Percent(5.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                margin: UiRect::top(Val::Percent(3.0)),
                flex_grow: 0.0,
                flex_basis: Val::Percent(5.0),
                ..default()
            })
            .with_children(nav_buttons);
    };

    commands
        .spawn(Node {
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(2.0)),
            position_type: PositionType::Absolute,
            ..default()
        })
        .insert(UserManualUI)
        .with_children(|parent| {
            // Add menu background first
            parent
                .spawn(ImageNode {
                    image: ui_assets.menu_background_low_contrast.clone(),
                    ..default()
                })
                .insert(Node {
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    position_type: PositionType::Absolute,
                    ..default()
                })
                .insert(ZIndex(-10));

            // Then add the content on top
            page_content(parent);
        });
}

pub(crate) fn user_manual_system(
    keyboard_input: Res<ButtonInput<KeyCode>>,
    mut ev_navigation: MessageWriter<ManualNavigationEvent>,
    mut interaction_query: Query<
        (Ref<Interaction>, &Children),
        (Changed<Interaction>, With<Button>),
    >,
    text_query: Query<&Text>,
) {
    for (interaction, children) in &mut interaction_query {
        if interaction.is_changed() && *interaction == Interaction::Pressed {
            for child in children.iter() {
                if let Ok(text) = text_query.get(child) {
                    match text.0.as_str() {
                        "Previous" => {
                            ev_navigation.write(ManualNavigationEvent::PreviousPage);
                        }
                        "Next" => {
                            ev_navigation.write(ManualNavigationEvent::NextPage);
                        }
                        "Close" => {
                            ev_navigation.write(ManualNavigationEvent::Close);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    if keyboard_input.just_pressed(KeyCode::ArrowLeft) {
        ev_navigation.write(ManualNavigationEvent::PreviousPage);
    } else if keyboard_input.just_pressed(KeyCode::ArrowRight) {
        ev_navigation.write(ManualNavigationEvent::NextPage);
    } else if keyboard_input.just_pressed(KeyCode::Escape) {
        ev_navigation.write(ManualNavigationEvent::Close);
    }
}

pub(crate) fn setup(mut commands: Commands, ui_assets: Res<MenuAssets>) {
    // Spawn the 2D camera for the manual UI
    commands.spawn(Camera2d).insert(ManualCamera);

    // Draw the manual UI
    draw_manual_ui(&mut commands, &ui_assets);
}

fn redraw_manual_ui_system(
    mut commands: Commands,
    current_manual_page: Res<CurrentManualPage>,
    q_manual_ui: Query<Entity, With<UserManualUI>>,
    q_page_content: Query<Entity, With<PageContent>>,
    q_added_page_content: Query<Entity, Added<PageContent>>,
    manual_assets: Res<ManualAssets>,
    manuals: Res<Manual>,
) {
    if !current_manual_page.is_changed() && q_added_page_content.is_empty() {
        return;
    }

    // Get the ManualUI entity
    let Ok(_) = q_manual_ui.single() else {
        return;
    };

    // Get the PageContent entity
    let Ok(page_content_entity) = q_page_content.single() else {
        return;
    };

    // Despawn the existing page content
    commands
        .entity(page_content_entity)
        .despawn_related::<Children>();

    // Redraw the page content, changed "draw_page_content_obsolete"
    commands
        .entity(page_content_entity)
        .with_children(|parent| {
            draw_manual_page(parent, &manual_assets, &manuals, &current_manual_page);
        });
}

/// Handles manual navigation events.
fn handle_manual_navigation(
    mut ev_navigation: MessageReader<ManualNavigationEvent>,
    mut current_manual_page: ResMut<CurrentManualPage>,
    manuals: Res<Manual>,
    mut next_state: ResMut<NextState<UIContextState>>,
) {
    for ev in ev_navigation.read() {
        match ev {
            ManualNavigationEvent::PreviousPage => {
                if current_manual_page.1 > 0 {
                    current_manual_page.1 -= 1;
                } else if current_manual_page.0 > 0 {
                    current_manual_page.0 -= 1; // Go to the previous chapter
                    current_manual_page.1 = manuals.chapters[current_manual_page.0].pages.len() - 1;
                } else {
                    trace!("Already at the beginning of the manual");
                }
            }

            ManualNavigationEvent::NextPage => {
                let current_chapter_size = manuals.chapters[current_manual_page.0].pages.len();
                if current_manual_page.1 + 1 < current_chapter_size {
                    current_manual_page.1 += 1;
                } else if current_manual_page.0 + 1 < manuals.chapters.len() {
                    current_manual_page.0 += 1; // Go to the next chapter
                    current_manual_page.1 = 0;
                } else {
                    trace!("Already at the end of the manual");
                }
            }

            ManualNavigationEvent::Close => next_state.set(UIContextState::MainMenu),
        }
    }
}

/// System to control the visibility of navigation buttons in the manual.
fn update_navigation_button_visibility(
    current_manual_page: Res<CurrentManualPage>,
    manuals: Res<Manual>,
    mut button_query: Query<(&Children, &mut Visibility), With<Button>>,
    text_query: Query<&Text>,
) {
    for (children, mut visibility) in &mut button_query {
        for child in children.iter() {
            if let Ok(text) = text_query.get(child) {
                let is_first = text.0 == "Previous"
                    && current_manual_page.1 == 0
                    && current_manual_page.0 == 0;
                let current_chapter_size = manuals.chapters[current_manual_page.0].pages.len();
                let is_last = text.0 == "Next"
                    && current_manual_page.1 + 1 == current_chapter_size
                    && current_manual_page.0 + 1 == manuals.chapters.len();

                *visibility = if is_first || is_last {
                    Visibility::Hidden
                } else {
                    Visibility::Visible
                };
            }
        }
    }
}

pub(crate) fn cleanup(
    mut commands: Commands,
    q_manual_ui: Query<Entity, With<UserManualUI>>,
    q_camera: Query<Entity, With<ManualCamera>>,
) {
    // Despawn the manual UI
    for entity in q_manual_ui.iter() {
        commands.entity(entity).despawn();
    }

    // Despawn the manual camera
    for entity in q_camera.iter() {
        commands.entity(entity).despawn();
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(OnEnter(UIContextState::UserManual), setup)
        .add_systems(OnExit(UIContextState::UserManual), cleanup)
        .add_systems(
            Update,
            (
                user_manual_system,
                handle_manual_navigation,
                update_navigation_button_visibility,
                redraw_manual_ui_system,
            )
                .chain()
                .run_if(in_state(UIContextState::UserManual)),
        ) // Add event handler system
        .add_message::<ManualNavigationEvent>() // Register the event
        .insert_resource(CurrentManualPage::default());
}
