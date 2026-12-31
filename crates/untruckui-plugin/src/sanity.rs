use crate::assets::TruckUiAssets;
use crate::colors;
use bevy::color::palettes::css;
use bevy::prelude::*;
use std::collections::HashMap;
use uncommon_app_core::platform::plt::{FONT_SCALE, UI_SCALE};
use uninput_core::states::InGameUiState;
use unplayer_core::colors::player_color;
use unplayer_core::components::{
    MainPlayer, PlayerDisconnected, PlayerInactive, PlayerLeftMission, PlayerSpectating,
    PlayerSprite,
};
use unreplicon_core::components::LobbyInfo;
use untruck_core::components::in_truck::InTruck;
use unvitals_core::components::PlayerVitals;
use uuid::Uuid;

const MARGIN_PERCENT: f32 = 0.5 * UI_SCALE;
const TEXT_MARGIN: UiRect = UiRect::percent(2.0 * UI_SCALE, 0.0, 0.0, 0.0);

#[derive(Component, Debug)]
pub(crate) struct SanityText;

pub(crate) fn setup_sanity_ui(p: &mut ChildSpawnerCommands, handles: &TruckUiAssets) {
    let title = (
        Text::new("Sanity"),
        TextFont {
            font: handles.font_londrina_light.clone(),
            font_size: 35.0 * FONT_SCALE,
            ..default()
        },
        TextColor(colors::TRUCKUI_ACCENT_COLOR),
        Node {
            height: Val::Px(40.0 * UI_SCALE),
            ..default()
        },
    );
    p.spawn(title);

    // Sanity contents
    p.spawn(Node {
        border: UiRect::top(Val::Px(2.0 * UI_SCALE)),
        height: Val::Px(0.0 * UI_SCALE),
        ..default()
    })
    .insert(BorderColor::all(colors::TRUCKUI_ACCENT_COLOR));

    p.spawn((
        Node {
            margin: UiRect {
                top: Val::Px(10.0 * UI_SCALE),
                ..TEXT_MARGIN
            },
            flex_direction: FlexDirection::Column,
            ..default()
        },
        SanityText,
    ));

    p.spawn(Node {
        justify_content: JustifyContent::FlexStart,
        flex_direction: FlexDirection::Column,
        row_gap: Val::Percent(MARGIN_PERCENT),
        flex_grow: 1.0,
        ..default()
    });
}

const INCAPACITATED_TEXT_COLOR: Color = Color::srgba(0.88, 0.45, 0.45, 1.0);

fn format_player_status(name: &str, vitals: &PlayerVitals, is_incapacitated: bool) -> String {
    let sanity = vitals.sanity.clamp(0.0, 100.0) + 0.0;
    if is_incapacitated {
        format!("{name}:\n  {sanity:.0}% Sanity, Passed Out")
    } else {
        let health = vitals.health.clamp(0.0, 100.0) + 0.0;
        format!("{name}:\n  {sanity:.0}% Sanity, {health:.0}% Health")
    }
}

fn update_sanity(
    mut commands: Commands,
    handles: Res<TruckUiAssets>,
    qp: Query<
        (
            &PlayerVitals,
            &PlayerSprite,
            Has<MainPlayer>,
            Has<PlayerDisconnected>,
            Has<PlayerInactive>,
            Has<InTruck>,
            Has<PlayerSpectating>,
        ),
        Without<PlayerLeftMission>,
    >,
    q_lobby: Query<&LobbyInfo>,
    q_container: Query<Entity, With<SanityText>>,
    mut q_text: Query<&mut Text>,
    mut last_container: Local<Option<Entity>>,
    mut last_order: Local<Vec<(Uuid, bool, bool, bool, bool, bool, u8)>>,
    mut text_map: Local<HashMap<Uuid, Entity>>,
) {
    let Ok(container_entity) = q_container.single() else {
        return;
    };

    let lobby_info = q_lobby.single().ok();

    let mut players: Vec<_> = qp.iter().collect();
    players.sort_by(|a, b| {
        // Sort MainPlayer first
        if a.2 != b.2 {
            return b.2.cmp(&a.2);
        }
        // Then by connection state (Active > Inactive > Disconnected)
        // a.3=disc, a.4=inact. We want disc last, then inact.
        let state_score = |disc, inact| {
            if disc {
                2
            } else if inact {
                1
            } else {
                0
            }
        };
        let score_a = state_score(a.3, a.4);
        let score_b = state_score(b.3, b.4);
        if score_a != score_b {
            return score_a.cmp(&score_b);
        }
        // Then by network_id
        a.1.network_id.0.cmp(&b.1.network_id.0)
    });

    let current_order: Vec<_> = players
        .iter()
        .map(|(v, s, main, disc, inact, in_truck, spectating)| {
            let tint = lobby_info
                .and_then(|li| li.players.iter().find(|p| p.player_uuid == s.id))
                .map(|p| p.tint_color_index)
                .unwrap_or(0);
            let is_incapacitated = *spectating || v.health <= 0.0;
            (
                s.id,
                *main,
                *disc,
                *inact,
                *in_truck,
                is_incapacitated,
                tint,
            )
        })
        .collect();

    if *last_container != Some(container_entity) || *last_order != current_order {
        *last_container = Some(container_entity);
        *last_order = current_order;
        text_map.clear();
        commands.entity(container_entity).despawn_children();

        if players.is_empty() {
            commands.entity(container_entity).with_children(|p| {
                p.spawn((
                    Text::new("No player data available"),
                    TextFont {
                        font: handles.font_chakra_light.clone(),
                        font_size: 18.0 * FONT_SCALE,
                        ..default()
                    },
                    TextColor(colors::TRUCKUI_TEXT_COLOR),
                ));
            });
        } else {
            for (vitals, sprite, _main, is_disc, is_inact, is_in_truck, is_spectating) in &players {
                let tint = lobby_info
                    .and_then(|li| li.players.iter().find(|p| p.player_uuid == sprite.id))
                    .map(|p| p.tint_color_index)
                    .unwrap_or(0);
                let is_incapacitated = *is_spectating || vitals.health <= 0.0;

                let color = if *is_disc {
                    css::GRAY.into()
                } else if is_incapacitated {
                    INCAPACITATED_TEXT_COLOR
                } else if *is_inact {
                    css::YELLOW.into()
                } else if *is_in_truck {
                    // Light pale green as requested
                    Color::srgba(0.7, 0.9, 0.7, 1.0)
                } else {
                    colors::TRUCKUI_TEXT_COLOR
                };

                let player_tint = player_color(tint as usize);

                commands.entity(container_entity).with_children(|p| {
                    p.spawn(Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(5.0 * UI_SCALE),
                        margin: UiRect::top(Val::Px(5.0 * UI_SCALE)),
                        ..default()
                    })
                    .with_children(|row| {
                        // Tint square
                        row.spawn((
                            Node {
                                width: Val::Px(12.0 * UI_SCALE),
                                height: Val::Px(12.0 * UI_SCALE),
                                ..default()
                            },
                            BackgroundColor(player_tint),
                        ));
                        // Status text
                        let name =
                            unreplicon_core::identity::generate_deterministic_name(sprite.id);
                        let status_text = format_player_status(&name, vitals, is_incapacitated);
                        let text_entity = row
                            .spawn((
                                Text::new(status_text),
                                TextFont {
                                    font: handles.font_chakra_light.clone(),
                                    font_size: 18.0 * FONT_SCALE,
                                    ..default()
                                },
                                TextColor(color),
                            ))
                            .id();
                        text_map.insert(sprite.id, text_entity);
                    });
                });
            }
        }
    }

    // Update text content every frame
    for (vitals, sprite, _, _, _, _, is_spectating) in players {
        if let Some(&text_entity) = text_map.get(&sprite.id)
            && let Ok(mut text) = q_text.get_mut(text_entity)
        {
            let name = unreplicon_core::identity::generate_deterministic_name(sprite.id);
            let is_incapacitated = is_spectating || vitals.health <= 0.0;
            let new_content = format_player_status(&name, vitals, is_incapacitated);
            if text.0 != new_content {
                text.0 = new_content;
            }
        }
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        FixedUpdate,
        update_sanity.run_if(in_state(InGameUiState::Truck)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use unreplicon_core::network_id::NetworkId;

    #[test]
    fn update_sanity_repopulates_children_when_container_is_respawned() {
        let mut app = App::new();
        app.insert_resource(TruckUiAssets {
            font_londrina_light: Handle::default(),
            font_chakra_light: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_semibold: Handle::default(),
        });
        app.add_systems(Update, update_sanity);

        app.world_mut().spawn((
            PlayerVitals {
                sanity: 82.0,
                health: 95.0,
                ..Default::default()
            },
            PlayerSprite::new(Uuid::from_u128(1), NetworkId(1)),
            MainPlayer,
        ));

        let first_container = app.world_mut().spawn((Node::default(), SanityText)).id();
        app.update();

        let first_children = app
            .world()
            .get::<Children>(first_container)
            .expect("first container should be populated with player rows");
        assert!(!first_children.is_empty());

        // Simulate closing and reopening the Van UI: old SanityText container is despawned
        // and a new one is spawned while the player list remains unchanged.
        app.world_mut().entity_mut(first_container).despawn();
        let reopened_container = app.world_mut().spawn((Node::default(), SanityText)).id();
        app.update();

        let reopened_children = app
            .world()
            .get::<Children>(reopened_container)
            .expect("reopened container should be repopulated even when player order is unchanged");
        assert!(!reopened_children.is_empty());
    }

    #[test]
    fn format_player_status_clamps_negative_zero_and_marks_passed_out() {
        let dead_vitals = PlayerVitals {
            sanity: 56.0,
            health: -0.19,
            ..Default::default()
        };
        let dead_text = format_player_status("G.Q.Bea-Theodore", &dead_vitals, true);
        assert!(dead_text.contains("56% Sanity, Passed Out"));
        assert!(!dead_text.contains("-0%"));

        let neg_sanity = PlayerVitals {
            sanity: -0.2,
            health: 40.0,
            ..Default::default()
        };
        let clamped_text = format_player_status("Alice", &neg_sanity, false);
        assert!(clamped_text.contains("0% Sanity, 40% Health"));
        assert!(!clamped_text.contains("-0%"));
    }

    #[test]
    fn update_sanity_renders_spectating_and_dead_players_as_passed_out_in_coral() {
        let mut app = App::new();
        app.insert_resource(TruckUiAssets {
            font_londrina_light: Handle::default(),
            font_chakra_light: Handle::default(),
            font_titillium_regular: Handle::default(),
            font_titillium_semibold: Handle::default(),
            font_victor_semibold: Handle::default(),
        });
        app.add_systems(Update, update_sanity);

        app.world_mut().spawn((
            PlayerVitals {
                sanity: 56.0,
                health: -0.19,
                ..Default::default()
            },
            PlayerSprite::new(Uuid::from_u128(2), NetworkId(2)),
            PlayerInactive,
        ));
        app.world_mut().spawn((
            PlayerVitals {
                sanity: 70.0,
                health: 25.0,
                ..Default::default()
            },
            PlayerSprite::new(Uuid::from_u128(3), NetworkId(3)),
            PlayerSpectating,
        ));
        app.world_mut().spawn((Node::default(), SanityText));
        app.update();

        let texts: Vec<(String, Color)> = app
            .world_mut()
            .query::<(&Text, &TextColor)>()
            .iter(app.world())
            .map(|(t, c)| (t.0.clone(), c.0))
            .collect();
        assert_eq!(texts.len(), 2);
        for (txt, color) in &texts {
            assert!(txt.contains("Passed Out"), "expected Passed Out in {txt:?}");
            assert!(!txt.contains("-0%"), "unexpected -0% in {txt:?}");
            assert_eq!(*color, INCAPACITATED_TEXT_COLOR);
        }
    }
}
