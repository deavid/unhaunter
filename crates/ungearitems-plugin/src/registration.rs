use bevy::prelude::*;
use bevy_replicon::prelude::AppMarkerExt;
use bevy_replicon::prelude::AppRuleExt;
use unbehavior_core::components::{Collision, InteractableByGhost};
use ungear_core::components::core::{
    Battery, Electronic, EvidenceSensor, GearSprite, Handheld, ItemDescription, ItemName,
    PerceivedClarity, StatusText,
};
use ungear_core::resources::spawner::{GearMetadata, GearSpawnerRegistry};
use ungear_core::types::gear::equipment::EquipmentPosition;
use ungear_core::types::gear::kind::GearKind;
use ungear_core::types::gear::sprite_id::GearSpriteID;
use ungearitems_core::components::flashlight::{Flashlight, FlashlightSkin};
use ungearitems_core::components::quartz::{QuartzStoneData, QuartzStoneSkin};
use ungearitems_core::components::recorder::Recorder;
use ungearitems_core::components::sage::{SageBundleData, SageBundleSkin};
use ungearitems_core::components::salt::{SaltData, SaltPile, SaltyTrace};
use ungearitems_core::components::thermometer::Thermometer;
use uninteraction_core::interaction::Toggleable;
use uninvestigation_core::evidence::Evidence;
use unlight_core::components::LightEmitter;
use unlight_core::types::light_type::LightType;
use unreplicon_core::noop::{noop_remove, noop_write};
use unreplicon_core::ownership::LocallyOwned;

use crate::components::compass::Compass;
use crate::components::emfmeter::EMFMeter;
use crate::components::estaticmeter::EStaticMeter;
use crate::components::geigercounter::GeigerCounter;
use crate::components::ionmeter::IonMeter;
use crate::components::motionsensor::MotionSensor;
use crate::components::photocam::Photocam;
use crate::components::redtorch::{RedTorch, RedTorchSkin};
use crate::components::repellentflask::RepellentFlask;
use crate::components::spiritbox::SpiritBox;
use crate::components::thermalimager::ThermalImager;
use crate::components::uvtorch::{UVTorch, UVTorchSkin};
use crate::components::videocam::Videocam;

pub(crate) fn register_all_gear(app: &mut App, dedicated: bool) {
    app.replicate::<Flashlight>();
    app.replicate::<UVTorch>();
    app.replicate::<RedTorch>();
    app.replicate::<RepellentFlask>();
    app.replicate::<SaltData>();
    app.replicate::<SaltPile>();
    app.replicate::<SaltyTrace>();
    app.replicate::<SageBundleData>();
    app.replicate::<QuartzStoneData>();
    app.replicate::<MotionSensor>();
    app.replicate::<Compass>();
    app.set_marker_fns::<LocallyOwned, Flashlight>(noop_write::<Flashlight>, noop_remove);
    app.set_marker_fns::<LocallyOwned, UVTorch>(noop_write::<UVTorch>, noop_remove);
    app.set_marker_fns::<LocallyOwned, RedTorch>(noop_write::<RedTorch>, noop_remove);
    app.set_marker_fns::<LocallyOwned, RepellentFlask>(noop_write::<RepellentFlask>, noop_remove);
    app.set_marker_fns::<LocallyOwned, SaltData>(noop_write::<SaltData>, noop_remove);
    app.set_marker_fns::<LocallyOwned, SageBundleData>(noop_write::<SageBundleData>, noop_remove);
    app.set_marker_fns::<LocallyOwned, QuartzStoneData>(noop_write::<QuartzStoneData>, noop_remove);

    let mut registry = app.world_mut().resource_mut::<GearSpawnerRegistry>();
    register_gear_builders(&mut registry, dedicated);
}

fn register_gear_builders(registry: &mut GearSpawnerRegistry, dedicated: bool) {
    let skip_client_skins = dedicated;

    registry.register(
        GearKind::Flashlight,
        GearMetadata {
            name: "Flashlight".into(),
            description: "Iluminates the way. Imprescindible tool to work in the dark.".into(),
            sprite_idx: GearSpriteID::FlashlightOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Flashlight"));
            cmd.insert(ItemDescription::new(
                "Iluminates the way. Imprescindible tool to work in the dark.",
            ));
            cmd.insert(GearSprite(GearSpriteID::FlashlightOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(LightEmitter {
                power: 10.0,
                color: Color::WHITE,
                light_type: LightType::Visible,
            });
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 540.0,
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(Flashlight::default());
            if !skip_client_skins {
                cmd.insert(FlashlightSkin::default());
            }
        },
    );

    registry.register(
        GearKind::Thermometer,
        GearMetadata {
            name: "Thermometer".into(),
            description: "Reads the temperature of the room. Most paranormal interactions have been correlated with unusual cold temperatures.".into(),
            sprite_idx: GearSpriteID::ThermometerOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Thermometer"));
            cmd.insert(ItemDescription::new("Reads the temperature of the room. Most paranormal interactions have been correlated with unusual cold temperatures."));
            cmd.insert(GearSprite(GearSpriteID::ThermometerOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::FreezingTemp,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert(Electronic {
                sensitivity: 0.5,
                ..default()
            });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(Thermometer::default());
            }
        },
    );

    registry.register(
        GearKind::EMFMeter,
        GearMetadata {
            name: "EMF Meter".into(),
            description: "Used to find electric wires behind walls. Ghosts might disturb the electromagnetic field.".into(),
            sprite_idx: GearSpriteID::EMFMeterOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("EMF Meter"));
            cmd.insert(ItemDescription::new("Used to find electric wires behind walls. Ghosts might disturb the electromagnetic field."));
            cmd.insert(GearSprite(GearSpriteID::EMFMeterOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::EMFLevel5,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 540.0,
            });
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(EMFMeter::default());
            }
        },
    );

    registry.register(
        GearKind::Recorder,
        GearMetadata {
            name: "Recorder".into(),
            description:
                "Records ambient sounds and conversations. Sometimes it can capture EVP phenomena."
                    .into(),
            sprite_idx: GearSpriteID::RecorderOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Recorder"));
            cmd.insert(ItemDescription::new(
                "Records ambient sounds and conversations. Sometimes it can capture EVP phenomena.",
            ));
            cmd.insert(GearSprite(GearSpriteID::RecorderOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::EVPRecording,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                glitch_intensity: 0.0,
                glitch_timer: 0.0,
            });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 540.0,
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(Recorder::default());
            }
        },
    );

    registry.register(
        GearKind::GeigerCounter,
        GearMetadata {
            name: "Geiger Counter".into(),
            description: "Measures radioactivity by counting alpha and beta particles. It can be used to roughly locate the ghost with patience.".into(),
            sprite_idx: GearSpriteID::GeigerOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Geiger Counter"));
            cmd.insert(ItemDescription::new("Measures radioactivity by counting alpha and beta particles. It can be used to roughly locate the ghost with patience."));
            cmd.insert(GearSprite(GearSpriteID::GeigerOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::CPM500,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(GeigerCounter::default());
            }
        },
    );

    registry.register(
        GearKind::UVTorch,
        GearMetadata {
            name: "UV Torch".into(),
            description: "Ultraviolet light that can be used to expose evidence invisible to the naked eye since some substances react to it and glow.".into(),
            sprite_idx: GearSpriteID::UVTorchOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("UV Torch"));
            cmd.insert(ItemDescription::new("Ultraviolet light that can be used to expose evidence invisible to the naked eye since some substances react to it and glow."));
            cmd.insert(GearSprite(GearSpriteID::UVTorchOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::UVEctoplasm,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert(LightEmitter {
                power: 20.0,
                color: Color::srgb(0.60, 0.25, 1.00),
                light_type: LightType::UltraViolet,
            });
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 450.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(UVTorch::default());
            if !skip_client_skins {
                cmd.insert(UVTorchSkin::default());
            }
        },
    );

    registry.register(
        GearKind::IonMeter,
        GearMetadata {
            name: "Ion Meter".into(),
            description: "Detects charged particles in the air. Ghost leave a trace as they move and this tool may help following the ghost.".into(),
            sprite_idx: GearSpriteID::IonMeterOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Ion Meter"));
            cmd.insert(ItemDescription::new("Detects charged particles in the air. Ghost leave a trace as they move and this tool may help following the ghost."));
            cmd.insert(GearSprite(GearSpriteID::IonMeterOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(IonMeter::default());
            }
        },
    );

    registry.register(
        GearKind::SpiritBox,
        GearMetadata {
            name: "Spirit Box".into(),
            description: "A modified AM Radio that constantly changes radio stations. It is said that the ghost can manipulate this to send messages to the living if you're close to its breach, and with the lights off.".into(),
            sprite_idx: GearSpriteID::SpiritBoxOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Spirit Box"));
            cmd.insert(ItemDescription::new("A modified AM Radio that constantly changes radio stations. It is said that the ghost can manipulate this to send messages to the living if you're close to its breach, and with the lights off."));
            cmd.insert(GearSprite(GearSpriteID::SpiritBoxOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::SpiritBox,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 360.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(SpiritBox::default());
            }
        },
    );

    registry.register(
        GearKind::ThermalImager,
        GearMetadata {
            name: "Thermal Imager".into(),
            description: "Heat vision to see easily what's hot and what's cold. Might improve visibility of the paranormal and haunted objects.".into(),
            sprite_idx: GearSpriteID::ThermalImagerOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Thermal Imager"));
            cmd.insert(ItemDescription::new("Heat vision to see easily what's hot and what's cold. Might improve visibility of the paranormal and haunted objects."));
            cmd.insert(GearSprite(GearSpriteID::ThermalImagerOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(ThermalImager::default());
            }
        },
    );

    registry.register(
        GearKind::RedTorch,
        GearMetadata {
            name: "Red Torch".into(),
            description: "A simple red light used by astronomers to see on the dark without losing night vision eye's adaptation. But the ghost might also react to this too.".into(),
            sprite_idx: GearSpriteID::RedTorchOff.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Red Torch"));
            cmd.insert(ItemDescription::new("A simple red light used by astronomers to see on the dark without losing night vision eye's adaptation. But the ghost might also react to this too."));
            cmd.insert(GearSprite(GearSpriteID::RedTorchOff.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(EvidenceSensor {
                evidence: Evidence::RLPresence,
            });
            cmd.insert(LightEmitter {
                power: 8.0,
                color: Color::srgb(1.0, 0.20, 0.07),
                light_type: LightType::Red,
            });
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 450.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(RedTorch::default());
            if !skip_client_skins {
                cmd.insert(RedTorchSkin::default());
            }
        },
    );

    registry.register(
        GearKind::Photocam,
        GearMetadata {
            name: "Photo Camera".into(),
            description: "Takes photos, hopefully of something paranormal.".into(),
            sprite_idx: GearSpriteID::Photocam.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Photo Camera"));
            cmd.insert(ItemDescription::new(
                "Takes photos, hopefully of something paranormal.",
            ));
            cmd.insert(GearSprite(GearSpriteID::Photocam.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(Photocam::default());
            }
        },
    );

    registry.register(
        GearKind::Compass,
        GearMetadata {
            name: "Compass".into(),
            description: "Measures the Earth's magnetic field, and sometimes the ghost.".into(),
            sprite_idx: GearSpriteID::Compass.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Compass"));
            cmd.insert(ItemDescription::new(
                "Measures the Earth's magnetic field, and sometimes the ghost.",
            ));
            cmd.insert(GearSprite(GearSpriteID::Compass.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(Compass::default());
        },
    );

    registry.register(
        GearKind::EStaticMeter,
        GearMetadata {
            name: "Electrostatic Meter".into(),
            description:
                "Measures static electricity in the air. Might warn if the ghost is angering."
                    .into(),
            sprite_idx: GearSpriteID::EStaticMeter.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Electrostatic Meter"));
            cmd.insert(ItemDescription::new(
                "Measures static electricity in the air. Might warn if the ghost is angering.",
            ));
            cmd.insert(GearSprite(GearSpriteID::EStaticMeter.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(EStaticMeter::default());
            }
        },
    );

    registry.register(
        GearKind::Videocam,
        GearMetadata {
            name: "Video Camera NV".into(),
            description: "Mainly used for its infrared night vision, it can also transmit images to the van in real time.".into(),
            sprite_idx: GearSpriteID::Videocam.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Video Camera NV"));
            cmd.insert(ItemDescription::new("Mainly used for its infrared night vision, it can also transmit images to the van in real time."));
            cmd.insert(GearSprite(GearSpriteID::Videocam.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(LightEmitter {
                power: 35.0,
                color: Color::srgb(0.01, 1.00, 0.70),
                light_type: LightType::InfraRedNV,
            });
            cmd.insert(EvidenceSensor {
                evidence: Evidence::FloatingOrbs,
            });
            cmd.insert(PerceivedClarity::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 360.0,
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            if !skip_client_skins {
                cmd.insert(Videocam::default());
            }
        },
    );

    registry.register(
        GearKind::MotionSensor,
        GearMetadata {
            name: "Motion Sensor".into(),
            description: "Shoots an infrared beam that if cut will make the device beep. Can alert if a presence passes through.".into(),
            sprite_idx: GearSpriteID::MotionSensor.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Motion Sensor"));
            cmd.insert(ItemDescription::new("Shoots an infrared beam that if cut will make the device beep. Can alert if a presence passes through."));
            cmd.insert(GearSprite(GearSpriteID::MotionSensor.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Toggleable { is_on: false });
            cmd.insert_if_new(Battery {
                level: 1.0,
                drain_rate: 1.0 / 600.0,
            });
            cmd.insert(Electronic {
                sensitivity: 1.0,
                ..default()
            });
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(MotionSensor::default());
        },
    );

    registry.register(
        GearKind::RepellentFlask,
        GearMetadata {
            name: "Repellent".into(),
            description: "Crafted in the van, specifically targeting a single ghost type to be effective enough to expel a ghost.".into(),
            sprite_idx: GearSpriteID::RepelentFlaskEmpty.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Repellent"));
            cmd.insert(ItemDescription::new("Crafted in the van, specifically targeting a single ghost type to be effective enough to expel a ghost."));
            cmd.insert(GearSprite(GearSpriteID::RepelentFlaskEmpty.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(RepellentFlask::default());
        },
    );

    registry.register(
        GearKind::QuartzStone,
        GearMetadata {
            name: "Quartz Stone".into(),
            description: "A protective charm that absorbs the ghost's hunting energy, preventing or shortening hunts. The stone gradually cracks and eventually breaks after repeated uses.".into(),
            sprite_idx: GearSpriteID::QuartzStone0.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Quartz Stone"));
            cmd.insert(ItemDescription::new("A protective charm that absorbs the ghost's hunting energy, preventing or shortening hunts. The stone gradually cracks and eventually breaks after repeated uses."));
            cmd.insert(GearSprite(GearSpriteID::QuartzStone0.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(QuartzStoneData::default());
            if !skip_client_skins {
                cmd.insert(QuartzStoneSkin::default());
            }
        },
    );

    registry.register(
        GearKind::Salt,
        GearMetadata {
            name: "Salt".into(),
            description: "A bottle containing four charges of salt. Players can drop salt piles to repel the ghost and create temporary trails of UV-reactive salt particles.".into(),
            sprite_idx: GearSpriteID::Salt4.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Salt"));
            cmd.insert(ItemDescription::new("A bottle containing four charges of salt. Players can drop salt piles to repel the ghost and create temporary trails of UV-reactive salt particles."));
            cmd.insert(GearSprite(GearSpriteID::Salt4.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(SaltData::default());
        },
    );

    registry.register(
        GearKind::SageBundle,
        GearMetadata {
            name: "Sage Bundle".into(),
            description: "A bundle of sage that, when activated, burns slowly and emits soothing smoke particles that calm the ghost over time.".into(),
            sprite_idx: GearSpriteID::SageBundle0.to_visual_key(),
        },
        move |cmd| {
            cmd.insert(ItemName::new("Sage Bundle"));
            cmd.insert(ItemDescription::new("A bundle of sage that, when activated, burns slowly and emits soothing smoke particles that calm the ghost over time."));
            cmd.insert(GearSprite(GearSpriteID::SageBundle0.to_visual_key()));
            cmd.insert(StatusText::default());
            cmd.insert(Handheld);
            cmd.insert(EquipmentPosition::Stowed);
            cmd.insert(InteractableByGhost);
            cmd.insert(Collision);
            cmd.insert_if_new(SageBundleData::default());
            if !skip_client_skins {
                cmd.insert(SageBundleSkin::new());
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_all_kinds(dedicated: bool) -> (App, Vec<(GearKind, Entity)>) {
        let mut app = App::new();
        let mut registry = GearSpawnerRegistry::default();
        register_gear_builders(&mut registry, dedicated);

        let kinds = [
            GearKind::Flashlight,
            GearKind::Thermometer,
            GearKind::EMFMeter,
            GearKind::Recorder,
            GearKind::GeigerCounter,
            GearKind::UVTorch,
            GearKind::IonMeter,
            GearKind::SpiritBox,
            GearKind::ThermalImager,
            GearKind::RedTorch,
            GearKind::Photocam,
            GearKind::Compass,
            GearKind::EStaticMeter,
            GearKind::Videocam,
            GearKind::MotionSensor,
            GearKind::QuartzStone,
            GearKind::SageBundle,
        ];

        let mut entities = Vec::new();
        {
            let mut commands = app.world_mut().commands();
            for kind in kinds {
                let entity = registry.spawn(&mut commands, kind);
                entities.push((kind, entity));
            }
        }
        app.insert_resource(registry);
        app.update();
        (app, entities)
    }

    #[test]
    fn dedicated_omits_client_skins_and_sensors_while_client_attaches_them() {
        let (ded_app, ded_entities) = spawn_all_kinds(true);
        let ded_world = ded_app.world();
        for (kind, entity) in ded_entities {
            match kind {
                GearKind::Flashlight => assert!(ded_world.get::<FlashlightSkin>(entity).is_none()),
                GearKind::Thermometer => assert!(ded_world.get::<Thermometer>(entity).is_none()),
                GearKind::EMFMeter => assert!(ded_world.get::<EMFMeter>(entity).is_none()),
                GearKind::Recorder => assert!(ded_world.get::<Recorder>(entity).is_none()),
                GearKind::GeigerCounter => {
                    assert!(ded_world.get::<GeigerCounter>(entity).is_none())
                }
                GearKind::UVTorch => assert!(ded_world.get::<UVTorchSkin>(entity).is_none()),
                GearKind::IonMeter => assert!(ded_world.get::<IonMeter>(entity).is_none()),
                GearKind::SpiritBox => assert!(ded_world.get::<SpiritBox>(entity).is_none()),
                GearKind::ThermalImager => {
                    assert!(ded_world.get::<ThermalImager>(entity).is_none())
                }
                GearKind::RedTorch => assert!(ded_world.get::<RedTorchSkin>(entity).is_none()),
                GearKind::Photocam => assert!(ded_world.get::<Photocam>(entity).is_none()),
                GearKind::Compass => assert!(ded_world.get::<Compass>(entity).is_some()),
                GearKind::EStaticMeter => assert!(ded_world.get::<EStaticMeter>(entity).is_none()),
                GearKind::Videocam => assert!(ded_world.get::<Videocam>(entity).is_none()),
                GearKind::MotionSensor => assert!(ded_world.get::<MotionSensor>(entity).is_some()),
                GearKind::QuartzStone => {
                    assert!(ded_world.get::<QuartzStoneSkin>(entity).is_none())
                }
                GearKind::SageBundle => assert!(ded_world.get::<SageBundleSkin>(entity).is_none()),
                _ => unreachable!(),
            }
        }

        let (cli_app, cli_entities) = spawn_all_kinds(false);
        let cli_world = cli_app.world();
        for (kind, entity) in cli_entities {
            match kind {
                GearKind::Flashlight => assert!(cli_world.get::<FlashlightSkin>(entity).is_some()),
                GearKind::Thermometer => assert!(cli_world.get::<Thermometer>(entity).is_some()),
                GearKind::EMFMeter => assert!(cli_world.get::<EMFMeter>(entity).is_some()),
                GearKind::Recorder => assert!(cli_world.get::<Recorder>(entity).is_some()),
                GearKind::GeigerCounter => {
                    assert!(cli_world.get::<GeigerCounter>(entity).is_some())
                }
                GearKind::UVTorch => assert!(cli_world.get::<UVTorchSkin>(entity).is_some()),
                GearKind::IonMeter => assert!(cli_world.get::<IonMeter>(entity).is_some()),
                GearKind::SpiritBox => assert!(cli_world.get::<SpiritBox>(entity).is_some()),
                GearKind::ThermalImager => {
                    assert!(cli_world.get::<ThermalImager>(entity).is_some())
                }
                GearKind::RedTorch => assert!(cli_world.get::<RedTorchSkin>(entity).is_some()),
                GearKind::Photocam => assert!(cli_world.get::<Photocam>(entity).is_some()),
                GearKind::Compass => assert!(cli_world.get::<Compass>(entity).is_some()),
                GearKind::EStaticMeter => assert!(cli_world.get::<EStaticMeter>(entity).is_some()),
                GearKind::Videocam => assert!(cli_world.get::<Videocam>(entity).is_some()),
                GearKind::MotionSensor => assert!(cli_world.get::<MotionSensor>(entity).is_some()),
                GearKind::QuartzStone => {
                    assert!(cli_world.get::<QuartzStoneSkin>(entity).is_some())
                }
                GearKind::SageBundle => assert!(cli_world.get::<SageBundleSkin>(entity).is_some()),
                _ => unreachable!(),
            }
        }
    }
}
