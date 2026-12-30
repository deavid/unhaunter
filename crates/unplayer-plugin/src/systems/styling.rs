use bevy::prelude::*;
use unboard_core::components::mapcolor::MapColor;
use unplayer_core::colors;
use unplayer_core::components::Hiding;
use unplayer_core::components::PlayerLeftMission;
use unplayer_core::components::PlayerSpectating;
use unplayer_core::components::PlayerSprite;
use unreplicon_core::components::LobbyInfo;

pub(crate) fn apply_player_tint_color(
    q_lobby: Query<&LobbyInfo>,
    mut query: Query<(
        &PlayerSprite,
        &mut MapColor,
        Option<&mut Transform>,
        Has<Hiding>,
        Has<PlayerSpectating>,
        Has<PlayerLeftMission>,
    )>,
) {
    let lobby_info = q_lobby.single().ok();
    for (ps, mut map_color, maybe_transform, is_hiding, is_spectating, left_mission) in
        query.iter_mut()
    {
        let fallback_tint = ps.network_id.0 as usize % 9;
        let tint_index = lobby_info
            .and_then(|li| {
                li.players
                    .iter()
                    .find(|p| p.player_uuid == ps.id)
                    .map(|p| p.tint_color_index as usize)
            })
            .unwrap_or(fallback_tint);

        let mut color = colors::player_color(tint_index);

        // Make the in-mission tint lighter (20% brighter) so it doesn't overpower the sprite details.
        if let Color::Hsla(mut hsla) = color {
            hsla.lightness = (hsla.lightness * 1.2).min(1.0);
            color = Color::Hsla(hsla);
        }

        // Keep passed-out players (both local and teammates) visible at 50% opacity
        // and rotated 90° sideways so living teammates can locate them and their gear.
        let alpha = if left_mission {
            0.0
        } else if is_spectating {
            0.5
        } else if is_hiding {
            0.2
        } else {
            1.0
        };

        color.set_alpha(alpha);

        if map_color.color != color {
            map_color.color = color;
        }

        if let Some(mut transform) = maybe_transform {
            let target_rot = if is_spectating && !left_mission {
                Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)
            } else {
                Quat::IDENTITY
            };
            if transform.rotation != target_rot {
                transform.rotation = target_rot;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    #[test]
    fn passed_out_teammate_stays_visible_rotated_90_deg_at_half_alpha() {
        let mut app = App::new();
        app.add_systems(Update, apply_player_tint_color);

        let living = app
            .world_mut()
            .spawn((
                PlayerSprite::default(),
                MapColor::default(),
                Transform::default(),
            ))
            .id();
        let downed_teammate = app
            .world_mut()
            .spawn((
                PlayerSprite::default(),
                MapColor::default(),
                Transform::default(),
                PlayerSpectating,
            ))
            .id();
        let left = app
            .world_mut()
            .spawn((
                PlayerSprite::default(),
                MapColor::default(),
                Transform::default(),
                PlayerSpectating,
                PlayerLeftMission,
            ))
            .id();

        app.update();

        assert_eq!(
            app.world().get::<MapColor>(living).unwrap().color.alpha(),
            1.0
        );
        assert_eq!(
            app.world().get::<Transform>(living).unwrap().rotation,
            Quat::IDENTITY
        );

        let downed_alpha = app
            .world()
            .get::<MapColor>(downed_teammate)
            .unwrap()
            .color
            .alpha();
        assert!((downed_alpha - 0.5).abs() < 1e-4);
        assert_eq!(
            app.world()
                .get::<Transform>(downed_teammate)
                .unwrap()
                .rotation,
            Quat::from_rotation_z(FRAC_PI_2)
        );

        assert_eq!(
            app.world().get::<MapColor>(left).unwrap().color.alpha(),
            0.0
        );
        assert_eq!(
            app.world().get::<Transform>(left).unwrap().rotation,
            Quat::IDENTITY
        );
    }
}
