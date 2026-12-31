use bevy::prelude::*;
use ungear_core::components::core::StatusAccentColor;
use ungear_core::types::gear::equipment::EquipmentPosition;

pub(crate) mod compass;
pub(crate) mod emfmeter;
pub(crate) mod estaticmeter;
pub(crate) mod flashlight;
pub(crate) mod geigercounter;
pub(crate) mod ionmeter;
pub(crate) mod motionsensor;
pub(crate) mod photocam;
pub(crate) mod quartz;
pub(crate) mod recorder;
pub(crate) mod redtorch;
pub(crate) mod repellentflask;
pub(crate) mod sage;
pub(crate) mod salt;
pub(crate) mod spiritbox;
pub(crate) mod thermalimager;
pub(crate) mod thermometer;
pub(crate) mod uvtorch;
pub(crate) mod videocam;

pub(crate) fn update_status_accent_color(
    commands: &mut Commands,
    entity: Entity,
    accent_opt: Option<Mut<'_, StatusAccentColor>>,
    accent: Option<Color>,
) {
    if let Some(mut status_accent) = accent_opt {
        if status_accent.0 != accent {
            status_accent.0 = accent;
        }
    } else {
        commands.entity(entity).insert(StatusAccentColor(accent));
    }
}

pub(crate) fn equipment_audio_volume(
    ep: Option<&EquipmentPosition>,
    hand: f32,
    deployed: f32,
    stowed: f32,
) -> f32 {
    match ep {
        Some(EquipmentPosition::Hand(_)) => hand,
        Some(EquipmentPosition::Stowed) => stowed,
        Some(EquipmentPosition::Backpacked | EquipmentPosition::InVan) => 0.0,
        Some(EquipmentPosition::Deployed) | None => deployed,
    }
}
