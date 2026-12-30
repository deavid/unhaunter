use bevy::prelude::*;
use unaudiospatial_core::components::FlatAudio;
use ungear_core::components::core::{Battery, Electronic};
use ungear_core::components::playergear::PlayerGear;
use ungear_core::resources::backpack::BeltUiFeedbackState;
use ungear_core::types::gear::kind::GearKind;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightStatus};
use uninput_core::components::PlayerInput;
use uninteraction_core::interaction::{Toggleable, Triggered};
use unplayer_core::components::{MainPlayer, PlayerSpectating, PlayerSprite};

fn handle_hand_toggle(
    commands: &mut Commands,
    entity: Entity,
    is_main: bool,
    q_toggleable: &mut Query<(
        &mut Toggleable,
        Option<&Flashlight>,
        Option<&Battery>,
        Option<&Electronic>,
    )>,
) -> Option<bool> {
    let Ok((mut toggle, flashlight, battery, electronic)) = q_toggleable.get_mut(entity) else {
        commands.entity(entity).insert(Triggered);
        return None;
    };
    let next_on = if let Some(fl) = flashlight {
        fl.status.predicted_toggle_is_on(
            battery.map_or(1.0, |b| b.level),
            electronic.map_or(0.0, |e| e.glitch_timer),
        )
    } else {
        let mut target_on = if is_main { !toggle.is_on } else { toggle.is_on };
        if target_on && battery.is_some_and(|b| b.level <= 0.0) {
            target_on = false;
        }
        if toggle.is_on != target_on {
            toggle.is_on = target_on;
        }
        toggle.is_on
    };
    commands.entity(entity).insert(Triggered);
    Some(next_on)
}

fn trigger_local_toggle_feedback(
    commands: &mut Commands,
    player_gear: &PlayerGear,
    entity: Entity,
    is_on: bool,
    feedback: Option<&mut BeltUiFeedbackState>,
) {
    let sound = if is_on {
        "sounds/switch-on-1.ogg"
    } else {
        "sounds/switch-off-1.ogg"
    };
    FlatAudio::play_ui(commands, sound, 0.45);
    if let Some(fb) = feedback {
        let update_pill = player_gear.resolved_active_hand() == Some(entity);
        if let Some(slot) = player_gear.belt_slot_of(entity) {
            fb.trigger_power(slot, is_on, update_pill);
        } else if player_gear.overflow_entity() == Some(entity) {
            fb.trigger_pill_power(is_on);
        }
    }
}

fn find_backcompat_light_entity(
    player_gear: &PlayerGear,
    q_kind: &Query<&GearKind>,
    q_toggleable: &Query<(
        &mut Toggleable,
        Option<&Flashlight>,
        Option<&Battery>,
        Option<&Electronic>,
    )>,
) -> Option<Entity> {
    if let Some(active) = player_gear.resolved_active_hand()
        && q_kind.get(active).is_ok_and(GearKind::is_light_emitter)
    {
        return Some(active);
    }
    let carried = player_gear
        .belt
        .iter()
        .copied()
        .flatten()
        .chain(player_gear.overflow_entity());
    let mut first_flashlight = None;
    let mut first_light = None;
    for e in carried {
        let Ok(kind) = q_kind.get(e) else {
            continue;
        };
        if !kind.is_light_emitter() {
            continue;
        }
        if let Ok((toggle, fl, _, _)) = q_toggleable.get(e)
            && (toggle.is_on || fl.is_some_and(|f| f.status != FlashlightStatus::Off))
        {
            return Some(e);
        }
        if *kind == GearKind::Flashlight && first_flashlight.is_none() {
            first_flashlight = Some(e);
        }
        if first_light.is_none() {
            first_light = Some(e);
        }
    }
    first_flashlight
        .or(first_light)
        .or_else(|| player_gear.resolved_active_hand())
}

pub(crate) fn toggle_gear_from_use_intent(
    mut commands: Commands,
    mut feedback: Option<ResMut<BeltUiFeedbackState>>,
    mut q_players: Query<
        (&PlayerGear, &mut PlayerInput, Option<&MainPlayer>),
        (With<PlayerSprite>, Without<PlayerSpectating>),
    >,
    q_kind: Query<&GearKind>,
    mut q_toggleable: Query<(
        &mut Toggleable,
        Option<&Flashlight>,
        Option<&Battery>,
        Option<&Electronic>,
    )>,
) {
    for (player_gear, mut player_input, main_player) in q_players.iter_mut() {
        let is_main = main_player.is_some();
        if player_input.use_right_hand {
            player_input.use_right_hand = false;
            if let Some(entity) = player_gear.resolved_active_hand() {
                debug!(
                    "player_gear_usage_system: Processing active-hand item {:?} (is_main={:?})",
                    entity, is_main
                );
                if let Some(is_on) =
                    handle_hand_toggle(&mut commands, entity, is_main, &mut q_toggleable)
                    && is_main
                {
                    trigger_local_toggle_feedback(
                        &mut commands,
                        player_gear,
                        entity,
                        is_on,
                        feedback.as_deref_mut(),
                    );
                }
            }
        }
        if player_input.use_left_hand {
            player_input.use_left_hand = false;
            if let Some(entity) = find_backcompat_light_entity(player_gear, &q_kind, &q_toggleable)
            {
                debug!(
                    "player_gear_usage_system: Processing back-compat light item {:?} (is_main={:?})",
                    entity, is_main
                );
                if let Some(is_on) =
                    handle_hand_toggle(&mut commands, entity, is_main, &mut q_toggleable)
                    && is_main
                {
                    trigger_local_toggle_feedback(
                        &mut commands,
                        player_gear,
                        entity,
                        is_on,
                        feedback.as_deref_mut(),
                    );
                }
            }
        }
    }
}
