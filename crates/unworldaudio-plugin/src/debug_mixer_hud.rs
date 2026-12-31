//! Live on-screen Background & Weather Audio Mixer Debug HUD (`-80 dB` to `0 dB` bars).
//!
//! Docked top-left in `InGame` only on player-bearing nodes (`LocalPlayerRole`).
//! Hidden by default and toggleable with `F9`. Zero per-frame entity spawn/despawn.

use bevy::prelude::*;
use bevy_seedling::prelude::{SampleEffects, Volume, VolumeNode};
use unaudiobg_core::components::{GameSound, SoundType};
use uncommon_states_core::UIContextState;
use unmission_core::types::SimulationState;
use unreplicon_core::resources::LocalPlayerRole;

const DB_FLOOR: f32 = -80.0;
const HUD_WIDTH_PX: f32 = 290.0;
const BAR_WIDTH_PX: f32 = 100.0;
const BAR_HEIGHT_PX: f32 = 8.0;
const FONT_SIZE_PX: f32 = 11.0;

/// Live linear gain meters written every frame by `weather_bus` and `mundane_house`.
#[derive(Resource, Debug, Clone, Default)]
pub(crate) struct WeatherAudioDebugMeters {
    // 9 ExteriorWeatherPool stems
    pub ambient_clean: f32,
    pub wind_steady: f32,
    pub wind_gust: f32,
    pub storm_wind_wet: f32,
    pub rain_drops_mono: f32,
    pub rain_steady: f32,
    pub rain_runoff: f32,
    pub rain_heavy_yard: f32,
    pub rain_window_glass: f32,
    // 4 ExteriorWeatherBusNode tap gains
    pub tap_direct: f32,
    pub tap_van_cabin: f32,
    pub tap_mid_roof: f32,
    pub tap_deep_wall: f32,
    // 2 binaural portal kinds (peak linear gain across active emitters)
    pub portal_open_door: f32,
    pub portal_window: f32,
    // Mundane appliance hum
    pub appliance_fridge_hum: f32,
}

#[derive(Resource, Debug, Clone, Default)]
pub(crate) struct DebugMixerHudState {
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MixerTrack {
    BgHouse,
    BgHeartBeat,
    BgInsane,
    WxAmbientClean,
    WxWindSteady,
    WxWindGust,
    WxStormWindWet,
    WxRainDropsMono,
    WxRainSteady,
    WxRainRunoff,
    WxRainHeavyYard,
    WxRainWindowGlass,
    TapDirect,
    TapVanCabin,
    TapMidRoof,
    TapDeepWall,
    PortalOpenDoor,
    PortalWindow,
    AppFridge,
}

const ALL_TRACKS: &[(MixerTrack, &str)] = &[
    (MixerTrack::BgHouse, "BG House"),
    (MixerTrack::BgHeartBeat, "BG HeartBeat"),
    (MixerTrack::BgInsane, "BG Insane"),
    (MixerTrack::WxAmbientClean, "WX AmbientClean"),
    (MixerTrack::WxWindSteady, "WX WindSteady"),
    (MixerTrack::WxWindGust, "WX WindGust"),
    (MixerTrack::WxStormWindWet, "WX StormWindWet"),
    (MixerTrack::WxRainDropsMono, "WX RainDrops"),
    (MixerTrack::WxRainSteady, "WX RainSteady"),
    (MixerTrack::WxRainRunoff, "WX RainRunoff"),
    (MixerTrack::WxRainHeavyYard, "WX RainHeavy"),
    (MixerTrack::WxRainWindowGlass, "WX RainGlass"),
    (MixerTrack::TapDirect, "TAP Direct"),
    (MixerTrack::TapVanCabin, "TAP VanCabin"),
    (MixerTrack::TapMidRoof, "TAP MidRoof"),
    (MixerTrack::TapDeepWall, "TAP DeepWall"),
    (MixerTrack::PortalOpenDoor, "PRT OpenDoor"),
    (MixerTrack::PortalWindow, "PRT Window"),
    (MixerTrack::AppFridge, "APP Fridge"),
];

#[derive(Component)]
struct DebugMixerHudRoot;

#[derive(Component)]
struct DebugMixerBarFill(MixerTrack);

#[derive(Component)]
struct DebugMixerDbText(MixerTrack);

/// Converts a linear gain multiplier to `(dB, bar_fraction)` mapped over `[-80.0, 0.0] dB`.
pub(crate) fn linear_to_db_and_frac(linear: f32) -> (f32, f32) {
    if !linear.is_finite() || linear <= 1e-5 {
        return (f32::NEG_INFINITY, 0.0);
    }
    let db = 20.0 * linear.log10();
    let frac = ((db - DB_FLOOR) / -DB_FLOOR).clamp(0.0, 1.0);
    (db, frac)
}

fn format_db(db: f32) -> String {
    if !db.is_finite() {
        "-inf dB".to_string()
    } else if db > 0.0 {
        format!("+{db:.1} dB")
    } else {
        format!("{db:.1} dB")
    }
}

fn bar_color(db: f32) -> Color {
    if db > 0.0 {
        Color::srgb(0.95, 0.22, 0.22)
    } else if db >= -6.0 {
        Color::srgb(0.95, 0.72, 0.20)
    } else {
        Color::srgb(0.32, 0.76, 0.85)
    }
}

fn volume_to_linear(vol: Volume) -> f32 {
    match vol {
        Volume::Linear(v) => v,
        Volume::Decibels(db) => 10.0_f32.powf(db / 20.0),
    }
}

fn spawn_debug_mixer_hud(mut commands: Commands, hud_state: Res<DebugMixerHudState>) {
    let initial_vis = if hud_state.visible {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };

    commands
        .spawn((
            DebugMixerHudRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(48.0),
                left: Val::Px(10.0),
                width: Val::Px(HUD_WIDTH_PX),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(2.0),
                padding: UiRect::all(Val::Px(6.0)),
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.04, 0.06, 0.08, 0.84)),
            BorderColor::all(Color::srgba(0.32, 0.52, 0.62, 0.55)),
            ZIndex(900),
            Pickable::IGNORE,
            initial_vis,
        ))
        .with_children(|parent| {
            parent.spawn((
                Text::new("Audio Mixer Debug [F9]"),
                TextFont {
                    font_size: FONT_SIZE_PX + 1.0,
                    ..default()
                },
                TextColor(Color::srgb(0.86, 0.94, 0.98)),
                Node {
                    margin: UiRect::bottom(Val::Px(3.0)),
                    ..default()
                },
                Pickable::IGNORE,
            ));

            for &(track, label) in ALL_TRACKS {
                parent
                    .spawn((
                        Node {
                            width: Val::Percent(100.0),
                            height: Val::Px(13.0),
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            column_gap: Val::Px(4.0),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .with_children(|row| {
                        row.spawn((
                            Text::new(label),
                            TextFont {
                                font_size: FONT_SIZE_PX,
                                ..default()
                            },
                            TextColor(Color::srgb(0.80, 0.86, 0.90)),
                            Node {
                                width: Val::Px(108.0),
                                overflow: Overflow::clip(),
                                ..default()
                            },
                            Pickable::IGNORE,
                        ));

                        row.spawn((
                            Node {
                                width: Val::Px(BAR_WIDTH_PX),
                                height: Val::Px(BAR_HEIGHT_PX),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.14, 0.18, 0.22, 0.92)),
                            Pickable::IGNORE,
                        ))
                        .with_children(|bar_bg| {
                            bar_bg.spawn((
                                DebugMixerBarFill(track),
                                Node {
                                    width: Val::Percent(0.0),
                                    height: Val::Percent(100.0),
                                    ..default()
                                },
                                BackgroundColor(Color::srgb(0.32, 0.76, 0.85)),
                                Pickable::IGNORE,
                            ));
                        });

                        row.spawn((
                            DebugMixerDbText(track),
                            Text::new("-inf dB"),
                            TextFont {
                                font_size: FONT_SIZE_PX,
                                ..default()
                            },
                            TextColor(Color::srgb(0.75, 0.84, 0.90)),
                            Node {
                                width: Val::Px(56.0),
                                justify_content: JustifyContent::FlexEnd,
                                ..default()
                            },
                            TextLayout::new_with_justify(Justify::Right),
                            Pickable::IGNORE,
                        ));
                    });
            }
        });
}

fn despawn_debug_mixer_hud(mut commands: Commands, q_root: Query<Entity, With<DebugMixerHudRoot>>) {
    for entity in q_root.iter() {
        commands.entity(entity).despawn();
    }
}

fn reset_weather_audio_debug_meters(mut meters: ResMut<WeatherAudioDebugMeters>) {
    *meters = WeatherAudioDebugMeters::default();
}

#[allow(clippy::too_many_arguments)]
fn update_debug_mixer_hud(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut hud_state: ResMut<DebugMixerHudState>,
    meters: Res<WeatherAudioDebugMeters>,
    q_bg: Query<(&GameSound, &SampleEffects)>,
    q_vol: Query<&VolumeNode>,
    mut q_root: Query<&mut Visibility, With<DebugMixerHudRoot>>,
    mut q_bars: Query<(&DebugMixerBarFill, &mut Node, &mut BackgroundColor)>,
    mut q_texts: Query<(&DebugMixerDbText, &mut Text, &mut TextColor)>,
) {
    if keyboard.just_pressed(KeyCode::F9) {
        hud_state.visible = !hud_state.visible;
    }

    let target_vis = if hud_state.visible {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    for mut vis in q_root.iter_mut() {
        *vis = target_vis;
    }

    if !hud_state.visible {
        return;
    }

    let mut bg_house = 0.0_f32;
    let mut bg_heartbeat = 0.0_f32;
    let mut bg_insane = 0.0_f32;
    for (sound, effects) in q_bg.iter() {
        let mut linear = 0.0_f32;
        for effect in effects.iter() {
            if let Ok(vn) = q_vol.get(effect) {
                linear = volume_to_linear(vn.volume);
                break;
            }
        }
        match sound.class {
            SoundType::BackgroundHouse => bg_house = bg_house.max(linear),
            SoundType::HeartBeat => bg_heartbeat = bg_heartbeat.max(linear),
            SoundType::Insane => bg_insane = bg_insane.max(linear),
            SoundType::BackgroundStreet => {}
        }
    }

    let gain_for = |track: MixerTrack| -> f32 {
        match track {
            MixerTrack::BgHouse => bg_house,
            MixerTrack::BgHeartBeat => bg_heartbeat,
            MixerTrack::BgInsane => bg_insane,
            MixerTrack::WxAmbientClean => meters.ambient_clean,
            MixerTrack::WxWindSteady => meters.wind_steady,
            MixerTrack::WxWindGust => meters.wind_gust,
            MixerTrack::WxStormWindWet => meters.storm_wind_wet,
            MixerTrack::WxRainDropsMono => meters.rain_drops_mono,
            MixerTrack::WxRainSteady => meters.rain_steady,
            MixerTrack::WxRainRunoff => meters.rain_runoff,
            MixerTrack::WxRainHeavyYard => meters.rain_heavy_yard,
            MixerTrack::WxRainWindowGlass => meters.rain_window_glass,
            MixerTrack::TapDirect => meters.tap_direct,
            MixerTrack::TapVanCabin => meters.tap_van_cabin,
            MixerTrack::TapMidRoof => meters.tap_mid_roof,
            MixerTrack::TapDeepWall => meters.tap_deep_wall,
            MixerTrack::PortalOpenDoor => meters.portal_open_door,
            MixerTrack::PortalWindow => meters.portal_window,
            MixerTrack::AppFridge => meters.appliance_fridge_hum,
        }
    };

    for (fill, mut node, mut bg) in q_bars.iter_mut() {
        let (db, frac) = linear_to_db_and_frac(gain_for(fill.0));
        node.width = Val::Percent(frac * 100.0);
        bg.0 = bar_color(db);
    }

    for (txt_tag, mut text, mut color) in q_texts.iter_mut() {
        let (db, _) = linear_to_db_and_frac(gain_for(txt_tag.0));
        text.0 = format_db(db);
        color.0 = if db > 0.0 {
            Color::srgb(1.0, 0.42, 0.42)
        } else if db >= -6.0 {
            Color::srgb(1.0, 0.82, 0.35)
        } else {
            Color::srgb(0.75, 0.84, 0.90)
        };
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<WeatherAudioDebugMeters>()
        .init_resource::<DebugMixerHudState>()
        .add_systems(
            OnEnter(UIContextState::InGame),
            spawn_debug_mixer_hud.run_if(resource_exists::<LocalPlayerRole>),
        )
        .add_systems(
            OnExit(UIContextState::InGame),
            (despawn_debug_mixer_hud, reset_weather_audio_debug_meters),
        )
        .add_systems(
            OnEnter(SimulationState::TearingDown),
            (despawn_debug_mixer_hud, reset_weather_audio_debug_meters),
        )
        .add_systems(
            Update,
            update_debug_mixer_hud
                .run_if(in_state(UIContextState::InGame))
                .run_if(resource_exists::<LocalPlayerRole>),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_to_db_and_frac_matches_expected_scale() {
        let (db0, f0) = linear_to_db_and_frac(0.0);
        assert!(db0.is_infinite() && db0.is_sign_negative());
        assert_eq!(f0, 0.0);

        let (db_floor, f_floor) = linear_to_db_and_frac(1e-4);
        assert!((db_floor - (-80.0)).abs() < 1e-3);
        assert!((f_floor - 0.0).abs() < 1e-5);

        let (db_half, f_half) = linear_to_db_and_frac(0.5);
        assert!((db_half - (-6.0206)).abs() < 0.01);
        assert!((f_half - 0.9247).abs() < 0.01);

        let (db_one, f_one) = linear_to_db_and_frac(1.0);
        assert!((db_one - 0.0).abs() < 1e-5);
        assert!((f_one - 1.0).abs() < 1e-5);

        let (db_hot, f_hot) = linear_to_db_and_frac(2.0);
        assert!((db_hot - 6.0206).abs() < 0.01);
        assert!((f_hot - 1.0).abs() < 1e-5);
    }

    #[test]
    fn debug_mixer_hud_defaults_hidden_and_resets_meters() {
        assert!(!DebugMixerHudState::default().visible);

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(WeatherAudioDebugMeters {
            rain_steady: 0.75,
            tap_direct: 1.0,
            portal_open_door: 0.42,
            appliance_fridge_hum: 0.14,
            ..Default::default()
        });
        app.add_systems(Update, reset_weather_audio_debug_meters);
        app.update();

        let meters = app.world().resource::<WeatherAudioDebugMeters>();
        assert_eq!(meters.rain_steady, 0.0);
        assert_eq!(meters.tap_direct, 0.0);
        assert_eq!(meters.portal_open_door, 0.0);
        assert_eq!(meters.appliance_fridge_hum, 0.0);
    }
}
