use bevy::prelude::*;

use crate::assets::GameUiAssets;
use crate::resources::hint_ui_state::{HintAnimationPhase, HintUiState};
use uncommon_app_core::platform::plt;
use uncommon_states_core::UIContextState;
use unnoise_core::weather::WeatherEventSignal;
use unwalkie_core::events::hint::OnScreenHintEvent;

#[derive(Component, Debug, Default)]
struct HintBoxUIRoot;

#[derive(Component, Debug, Default)]
struct HintBoxText;

const HINT_BOX_WIDTH_PX: f32 = 350.0;
const HINT_BOX_MARGIN_LEFT_PX: f32 = 20.0;
const HINT_BOX_OFFSCREEN_LEFT_PX: f32 = -(HINT_BOX_WIDTH_PX + HINT_BOX_MARGIN_LEFT_PX);
const HINT_BOX_ONSCREEN_LEFT_PX: f32 = HINT_BOX_MARGIN_LEFT_PX;
const HINT_BOX_BOTTOM_PX: f32 = 170.0;

const HINT_BOX_BACKGROUND_COLOR: Color = Color::WHITE;
const HINT_BOX_TEXT_COLOR: Color = Color::BLACK;
const HINT_BOX_BORDER_RADIUS_VAL: f32 = 10.0;
const HINT_BOX_PADDING_PX: f32 = 15.0;
const HINT_BOX_PADDING_UIVAL: UiRect = UiRect::all(Val::Px(HINT_BOX_PADDING_PX));

fn lerp(start: f32, end: f32, t: f32) -> f32 {
    start * (1.0 - t) + end * t
}

fn ease_out_quad(t: f32) -> f32 {
    1.0 - (1.0 - t) * (1.0 - t)
}

fn ease_in_quad(t: f32) -> f32 {
    t * t
}

pub(crate) fn app_setup(app: &mut App) {
    app.init_resource::<HintUiState>()
        .add_systems(OnEnter(UIContextState::InGame), setup_hint_ui_system)
        .add_systems(
            Update,
            hint_ui_event_and_animation_system.run_if(in_state(UIContextState::InGame)),
        )
        .add_systems(OnExit(UIContextState::InGame), cleanup_hint_ui_system);
}

fn setup_hint_ui_system(mut commands: Commands, ui_assets: Res<GameUiAssets>) {
    let font_handle: Handle<Font> = ui_assets.font_overlock_regular.clone();
    let text_font_size = 18.0 * plt::FONT_SCALE;

    commands
        .spawn((
            HintBoxUIRoot,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(HINT_BOX_OFFSCREEN_LEFT_PX),
                bottom: Val::Px(HINT_BOX_BOTTOM_PX),
                width: Val::Px(HINT_BOX_WIDTH_PX),
                min_height: Val::Px(50.0),
                padding: HINT_BOX_PADDING_UIVAL,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexStart,
                flex_wrap: FlexWrap::Wrap,
                border_radius: BorderRadius::all(Val::Px(HINT_BOX_BORDER_RADIUS_VAL)),
                ..default()
            },
            BackgroundColor(HINT_BOX_BACKGROUND_COLOR),
            Visibility::Hidden,
            ZIndex(100),
        ))
        .with_children(|parent| {
            parent.spawn((
                HintBoxText,
                Text("".to_string()),
                TextFont {
                    font: font_handle.clone(),
                    font_size: text_font_size,
                    ..default()
                },
                TextColor(HINT_BOX_TEXT_COLOR),
                Node {
                    max_width: Val::Px(HINT_BOX_WIDTH_PX - (2.0 * HINT_BOX_PADDING_PX)),
                    ..default()
                },
            ));
        });
}

fn weather_power_toast_text(signal: WeatherEventSignal) -> Option<&'static str> {
    match signal {
        WeatherEventSignal::RepellentUpsLockedOut => {
            Some("UPS CRITICAL (<15%) — Insufficient Peak Power for Repellent.")
        }
        // Grid/UPS transition tooltips fire strictly via `WalkiePlay -> OnScreenHintEvent`
        // right after Emma begins speaking so they never preempt or duplicate her radio line.
        WeatherEventSignal::GridBrownoutStarted
        | WeatherEventSignal::StreetBlackoutStarted
        | WeatherEventSignal::VanUpsCritical
        | WeatherEventSignal::StormApproaching
        | WeatherEventSignal::GridRestored => None,
    }
}

fn hint_ui_event_and_animation_system(
    mut events: MessageReader<OnScreenHintEvent>,
    mut weather_signals: Option<MessageReader<WeatherEventSignal>>,
    mut ui_state: ResMut<HintUiState>,
    mut hint_box_query: Query<(&mut Node, &mut Visibility), With<HintBoxUIRoot>>,
    mut text_query: Query<&mut Text, With<HintBoxText>>,
    time: Res<Time>,
) {
    if let Ok((mut hint_style, mut visibility)) = hint_box_query.single_mut()
        && let Ok(mut text_component) = text_query.single_mut()
    {
        let mut next_hint = events.read().last().map(|e| e.hint_text.clone());
        if let Some(ref mut reader) = weather_signals {
            for sig in reader.read() {
                if let Some(msg) = weather_power_toast_text(*sig) {
                    next_hint = Some(msg.to_string());
                }
            }
        }
        if let Some(hint_text) = next_hint {
            let slide_in_duration = ui_state.slide_in_duration;
            ui_state.current_text = hint_text;
            ui_state.phase = HintAnimationPhase::AnimatingIn;
            ui_state.animation_timer.set_duration(slide_in_duration);
            ui_state.animation_timer.reset();

            text_component.0 = ui_state.current_text.clone();
        }

        if ui_state.phase == HintAnimationPhase::Idle {
            if *visibility == Visibility::Hidden {
                hint_style.left = Val::Px(HINT_BOX_OFFSCREEN_LEFT_PX);
            }
            return;
        }

        if *visibility == Visibility::Hidden && ui_state.phase != HintAnimationPhase::Idle {
            *visibility = Visibility::Visible;
        }

        ui_state.animation_timer.tick(time.delta());
        let current_progress = ui_state.animation_timer.fraction();

        match ui_state.phase {
            HintAnimationPhase::AnimatingIn => {
                let eased_progress = ease_out_quad(current_progress);
                hint_style.left = Val::Px(lerp(
                    HINT_BOX_OFFSCREEN_LEFT_PX,
                    HINT_BOX_ONSCREEN_LEFT_PX,
                    eased_progress,
                ));
                if ui_state.animation_timer.is_finished() {
                    hint_style.left = Val::Px(HINT_BOX_ONSCREEN_LEFT_PX);
                    let visible_duration = ui_state.visible_duration;
                    ui_state.phase = HintAnimationPhase::Visible;
                    ui_state.animation_timer.set_duration(visible_duration);
                    ui_state.animation_timer.reset();
                }
            }
            HintAnimationPhase::Visible => {
                if ui_state.animation_timer.is_finished() {
                    let slide_out_duration = ui_state.slide_out_duration;
                    ui_state.phase = HintAnimationPhase::AnimatingOut;
                    ui_state.animation_timer.set_duration(slide_out_duration);
                    ui_state.animation_timer.reset();
                }
            }
            HintAnimationPhase::AnimatingOut => {
                let eased_progress = ease_in_quad(current_progress);
                hint_style.left = Val::Px(lerp(
                    HINT_BOX_ONSCREEN_LEFT_PX,
                    HINT_BOX_OFFSCREEN_LEFT_PX,
                    eased_progress,
                ));
                if ui_state.animation_timer.is_finished() {
                    hint_style.left = Val::Px(HINT_BOX_OFFSCREEN_LEFT_PX);
                    *visibility = Visibility::Hidden;
                    ui_state.phase = HintAnimationPhase::Idle;
                    text_component.0.clear();
                }
            }
            HintAnimationPhase::Idle => {}
        }
    }
}

fn cleanup_hint_ui_system(
    mut commands: Commands,
    mut ui_state: ResMut<HintUiState>,
    query: Query<Entity, With<HintBoxUIRoot>>,
) {
    *ui_state = HintUiState::default();
    for entity in query.iter() {
        commands.entity(entity).despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_hint_ui_resets_hint_ui_state_and_despawns_root() {
        let mut app = App::new();
        app.insert_resource(HintUiState {
            current_text: "Stale hint from mission 1".to_string(),
            phase: HintAnimationPhase::Visible,
            ..default()
        });
        let root = app.world_mut().spawn(HintBoxUIRoot).id();
        app.add_systems(Update, cleanup_hint_ui_system);

        app.update();

        assert!(app.world().get_entity(root).is_err());
        let state = app.world().resource::<HintUiState>();
        assert_eq!(state.phase, HintAnimationPhase::Idle);
        assert!(state.current_text.is_empty());
    }

    #[test]
    fn weather_power_toast_only_triggers_on_repellent_ups_lockout() {
        assert!(weather_power_toast_text(WeatherEventSignal::RepellentUpsLockedOut).is_some());
        assert!(weather_power_toast_text(WeatherEventSignal::GridBrownoutStarted).is_none());
        assert!(weather_power_toast_text(WeatherEventSignal::StreetBlackoutStarted).is_none());
        assert!(weather_power_toast_text(WeatherEventSignal::VanUpsCritical).is_none());
        assert!(weather_power_toast_text(WeatherEventSignal::StormApproaching).is_none());
        assert!(weather_power_toast_text(WeatherEventSignal::GridRestored).is_none());
    }
}
