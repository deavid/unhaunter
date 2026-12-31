use bevy::prelude::*;
use ungear_core::components::core::{
    GearSprite, ItemName, StatusAccentColor, StatusText, StatusTextRefreshTimer,
};
use ungear_core::types::gear::sprite_id::GearSpriteID;
pub(crate) use ungearitems_core::components::compass::Compass;
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::resources::LocalPlayerRole;

use crate::metrics;

const COMPASS_GAG_DURATION_SECS: f32 = 2.0;
const COLOR_COMPASS_SPIN: Color = Color::srgb(1.0, 0.48, 0.25);
const COLOR_COMPASS_DEFLECT: Color = Color::srgb(0.98, 0.85, 0.30);

fn format_compass_bearing(
    angle_rad: f32,
    anomaly_strength: f32,
    spinning: bool,
) -> (String, Option<Color>) {
    if spinning {
        return (
            "↻ SPINNING · Magnetic Surge!".to_string(),
            Some(COLOR_COMPASS_SPIN),
        );
    }

    let deg = angle_rad.rem_euclid(std::f32::consts::TAU).to_degrees();
    let deg_int = (deg.round() as u32) % 360;
    let arrows = ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"];
    let arrow_idx = (((deg + 22.5) / 45.0).floor() as usize) % 8;
    let cardinals = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    let card_idx = (((deg + 11.25) / 22.5).floor() as usize) % 16;

    let (tag, accent) = if anomaly_strength >= 0.35 {
        ("Deflecting", Some(COLOR_COMPASS_DEFLECT))
    } else {
        ("Steady", None)
    };

    (
        format!(
            "{} {} ({:03}°) · {}",
            arrows[arrow_idx], cardinals[card_idx], deg_int, tag
        ),
        accent,
    )
}

/// Client-local UI state for the compass `[R]` gag line so replicated `Compass`
/// updates from `AuthorityRole` never clobber the active 2.0s gag timer.
#[derive(Component, Debug, Default)]
pub(crate) struct CompassLocalUiState {
    pub gag_timer_secs: f32,
    pub last_toggle_on: bool,
}

#[allow(clippy::type_complexity)]
pub(crate) fn update_compass(
    mut commands: Commands,
    time: Res<Time>,
    mut q_compass: Query<(
        Entity,
        &Compass,
        Option<&mut CompassLocalUiState>,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &ItemName,
        Has<StatusTextRefreshTimer>,
    )>,
) {
    let measure = metrics::COMPASS_UPDATE.time_measure();
    let dt = time.delta_secs();

    for (entity, compass, local_ui, mut status, accent, mut sprite, toggle, name, has_timer) in
        q_compass.iter_mut()
    {
        sprite.0 = GearSpriteID::Compass.to_visual_key();

        let mut new_local_ui = None;
        let ui_state = match local_ui {
            Some(s) => s.into_inner(),
            None => new_local_ui.insert(CompassLocalUiState::default()),
        };

        // Preserve David's 2.0s `[R]` gag line whenever the player toggles the compass.
        if toggle.is_on != ui_state.last_toggle_on {
            ui_state.last_toggle_on = toggle.is_on;
            if toggle.is_on {
                ui_state.gag_timer_secs = COMPASS_GAG_DURATION_SECS;
            }
        }
        if ui_state.gag_timer_secs > 0.0 {
            ui_state.gag_timer_secs = (ui_state.gag_timer_secs - dt).max(0.0);
        }

        let (msg, accent_color) = if ui_state.gag_timer_secs > 0.0 {
            ("You managed to 'turn on' a compass".to_string(), None)
        } else {
            format_compass_bearing(
                compass.needle_angle_rad,
                compass.anomaly_strength,
                compass.spinning,
            )
        };

        if let Some(local_state) = new_local_ui {
            commands.entity(entity).insert(local_state);
        }

        let new_status = format!("{}: ANALOG\n{}", name.0, msg);
        status.update(entity, &mut commands, !has_timer, new_status);

        if let Some(mut acc) = accent {
            acc.0 = accent_color;
        } else if accent_color.is_some() {
            commands
                .entity(entity)
                .insert(StatusAccentColor(accent_color));
        }
    }

    measure.end_ms();
}

pub(crate) fn app_setup(app: &mut App) {
    app.add_systems(
        Update,
        update_compass.run_if(resource_exists::<LocalPlayerRole>),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn compass_gag_timer_lives_in_local_state_surviving_replicated_updates() {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(0.1));
        app.insert_resource(time);
        app.add_systems(Update, update_compass);

        let e = app
            .world_mut()
            .spawn((
                Compass::default(),
                StatusText::default(),
                GearSprite::default(),
                Toggleable { is_on: true },
                ItemName("Compass".into()),
            ))
            .id();

        app.update();
        assert!(
            app.world()
                .get::<StatusText>(e)
                .unwrap()
                .0
                .contains("turn on")
        );

        // Simulate authority overwriting the replicated Compass component.
        *app.world_mut().get_mut::<Compass>(e).unwrap() = Compass {
            needle_angle_rad: 1.2,
            anomaly_strength: 0.5,
            ..default()
        };
        app.update();
        assert!(
            app.world()
                .get::<StatusText>(e)
                .unwrap()
                .0
                .contains("turn on"),
            "authority Compass overwrite must not clear local 2.0s gag timer"
        );
    }
}
