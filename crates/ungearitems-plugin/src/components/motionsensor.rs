use bevy::prelude::*;
use ungear_core::components::core::{
    Battery, Electronic, GearSprite, ItemName, StatusAccentColor, StatusText,
};
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungear_core::types::gear::utils::on_off;
pub(crate) use ungearitems_core::components::motionsensor::MotionSensor;
use uninteraction_core::interaction::Toggleable;
use unmetrics_core::metrics::SendMetric;
use unreplicon_core::resources::LocalPlayerRole;

use crate::metrics;

pub(crate) const COLOR_MOTION_ALERT: Color = Color::srgb(0.30, 0.95, 0.85);
const MOTION_ALERT_WINDOW_SECS: f32 = 4.0;

#[allow(clippy::type_complexity)]
pub(crate) fn update_motionsensor(
    mut commands: Commands,
    mut q_motionsensor: Query<(
        Entity,
        &MotionSensor,
        &mut StatusText,
        Option<&mut StatusAccentColor>,
        &mut GearSprite,
        &Toggleable,
        &mut Battery,
        &Electronic,
        &ItemName,
    )>,
) {
    let measure = metrics::MOTIONSENSOR_UPDATE.time_measure();

    for (entity, sensor, mut status, accent, mut sprite, toggle, mut battery, electronic, name) in
        q_motionsensor.iter_mut()
    {
        battery.drain_rate = if toggle.is_on { 1.0 / 600.0 } else { 0.0 };
        sprite.0 = GearSpriteID::MotionSensor.to_visual_key();

        let on_s = on_off(toggle.is_on);
        let (msg, accent_color) = if !toggle.is_on {
            (String::new(), None)
        } else if electronic.glitch_timer > 0.0 {
            ("BEAM ERR / EMI".to_string(), None)
        } else if let Some(secs_since_trip) = sensor.secs_since_trip {
            let elapsed = secs_since_trip.max(0.0);
            if elapsed <= MOTION_ALERT_WINDOW_SECS {
                (
                    format!("MOTION! ({elapsed:.0}s ago) [x{}]", sensor.trip_count),
                    Some(COLOR_MOTION_ALERT),
                )
            } else {
                (format!("Clear (last: {elapsed:.0}s ago)"), None)
            }
        } else if sensor.arming_grace_secs > 0.0 {
            (format!("ARMING · {:.1}s", sensor.arming_grace_secs), None)
        } else {
            (
                format!("ARMED · {:.1}m beam", sensor.effective_beam_len),
                None,
            )
        };

        status.0 = format!("{}: {}\n{}", name.0, on_s, msg);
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
        update_motionsensor.run_if(resource_exists::<LocalPlayerRole>),
    );
}
