use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::picking::Pickable;
use bevy::prelude::*;

#[derive(Resource, Default)]
struct FpsOverlayVisible(bool);

#[derive(Component)]
struct FpsOverlayRoot;

#[derive(Component)]
struct FpsOverlayText;

#[derive(Resource)]
struct FpsOverlayTimer(Timer);

impl Default for FpsOverlayTimer {
    fn default() -> Self {
        Self(Timer::from_seconds(0.25, TimerMode::Repeating))
    }
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<FpsOverlayVisible>()
        .init_resource::<FpsOverlayTimer>()
        .add_systems(Startup, setup_fps_overlay)
        .add_systems(Update, (toggle_fps_overlay, update_fps_overlay));
}

fn setup_fps_overlay(mut commands: Commands) {
    commands
        .spawn((
            FpsOverlayRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(8.0),
                right: Val::Px(10.0),
                padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.04, 0.05, 0.08, 0.72)),
            GlobalZIndex(10_000),
            Pickable::IGNORE,
            Visibility::Hidden,
        ))
        .with_children(|parent| {
            parent.spawn((
                FpsOverlayText,
                Text::new("FPS: --.- (--.- ms)"),
                TextFont {
                    font_size: 14.0,
                    ..default()
                },
                TextColor(Color::srgb(0.85, 0.95, 0.85)),
                Pickable::IGNORE,
            ));
        });
}

fn toggle_fps_overlay(
    keys: Res<ButtonInput<KeyCode>>,
    mut visible: ResMut<FpsOverlayVisible>,
    mut q_root: Query<(&mut Node, &mut Visibility), With<FpsOverlayRoot>>,
) {
    if !keys.just_pressed(KeyCode::F3) {
        return;
    }

    visible.0 = !visible.0;
    let (display, visibility) = if visible.0 {
        (Display::Flex, Visibility::Visible)
    } else {
        (Display::None, Visibility::Hidden)
    };

    for (mut node, mut vis) in &mut q_root {
        node.display = display;
        *vis = visibility;
    }
}

fn format_fps_readout(fps: Option<f64>, ms: Option<f64>) -> String {
    match (fps, ms) {
        (Some(fps), Some(ms)) => format!("FPS: {fps:.1} ({ms:.1} ms)"),
        _ => "FPS: --.- (--.- ms)".to_string(),
    }
}

fn update_fps_overlay(
    visible: Res<FpsOverlayVisible>,
    time: Res<Time>,
    mut timer: ResMut<FpsOverlayTimer>,
    diagnostics: Res<DiagnosticsStore>,
    mut q_text: Query<&mut Text, With<FpsOverlayText>>,
) {
    if !visible.0 {
        return;
    }

    if !timer.0.tick(time.delta()).just_finished() {
        return;
    }

    let fps = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|d| d.smoothed());
    let ms = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FRAME_TIME)
        .and_then(|d| d.smoothed());
    let formatted = format_fps_readout(fps, ms);

    for mut text in &mut q_text {
        text.0.clone_from(&formatted);
    }
}
