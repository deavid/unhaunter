use crate::colors;
use crate::journalui::{FormulaCertaintyFill, FormulaCertaintyLabel};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_persistent::Persistent;
use undifficulty_core::current_difficulty::CurrentDifficulty;
use ungear_core::difficulty_ext::DifficultyGearExt;
use unghost_core::difficulty_ext::DifficultyGhostExt;
use uninvestigation_core::components::ghost_guess::GhostGuess;
use uninvestigation_core::evidence::Evidence;
use uninvestigation_core::ghost::GhostType;
use uninvestigation_core::messages::{RequestJournalEvidenceToggle, RequestJournalGhostToggle};
use uninvestigation_core::resources::potential_id_timer::PotentialIDTimer;
use unprofile_core::profile::PlayerProfileData;
use unreplicon_core::components::MissionGoalEntity;
use untruck_core::components::truck_ui_button::TruckUIButton;
use untruck_core::events::truck::TruckUIEvent;
use untruck_core::types::truck_button::{TruckButtonState, TruckButtonType};
use unwalkie_core::resources::WalkiePlay;

#[derive(SystemParam)]
pub(crate) struct JournalButtonParams<'w, 's> {
    pub interaction_query: Query<
        'w,
        's,
        (
            Ref<'static, Interaction>,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
            &'static Children,
            &'static mut TruckUIButton,
        ),
        With<Button>,
    >,
    pub q_textcolor: Query<'w, 's, &'static mut TextColor, Without<FormulaCertaintyLabel>>,
    pub q_certainty_fill: Query<
        'w,
        's,
        (&'static mut Node, &'static mut BackgroundColor),
        (With<FormulaCertaintyFill>, Without<Button>),
    >,
    pub q_certainty_label:
        Query<'w, 's, (&'static mut Text, &'static mut TextColor), With<FormulaCertaintyLabel>>,
    pub q_craft_tracker: Query<
        'w,
        's,
        &'static unreplicon_core::repellent_tracker::RepellentCraftTracker,
        With<MissionGoalEntity>,
    >,
    pub q_gear: Query<
        'w,
        's,
        &'static ungear_core::components::playergear::PlayerGear,
        With<unplayer_core::components::MainPlayer>,
    >,
    pub q_flask:
        Query<'w, 's, &'static ungearitems_core::components::repellentflask::RepellentFlask>,
    pub q_gg: Query<'w, 's, &'static GhostGuess, With<MissionGoalEntity>>,
    pub ev_truckui: MessageWriter<'w, TruckUIEvent>,
    pub walkie_play: ResMut<'w, WalkiePlay>,
    pub profile_data: ResMut<'w, Persistent<PlayerProfileData>>,
    pub potential_id_timer: ResMut<'w, PotentialIDTimer>,
    pub keyboard_input: Res<'w, ButtonInput<KeyCode>>,
    pub difficulty: Res<'w, CurrentDifficulty>,
    pub ev_evidence_toggle: MessageWriter<'w, RequestJournalEvidenceToggle>,
    pub ev_ghost_toggle: MessageWriter<'w, RequestJournalGhostToggle>,
}

pub(crate) fn formula_certainty_display(remaining: usize, total: usize) -> (f32, String, Color) {
    if remaining == 0 {
        (
            0.0,
            "CONFLICT — CHECK NOTES".to_string(),
            Color::srgb(0.95, 0.25, 0.25),
        )
    } else if remaining == 1 {
        (
            100.0,
            "100% — FORMULA LOCKED".to_string(),
            Color::srgb(0.25, 0.72, 1.0),
        )
    } else if remaining >= total || total == 0 {
        (
            0.0,
            format!("0% — {remaining} Candidates Open"),
            Color::srgb(0.95, 0.28, 0.25),
        )
    } else {
        let pct = (((total - remaining) as f32 / total as f32) * 100.0)
            .round()
            .clamp(1.0, 99.0);
        let color = if pct <= 25.0 {
            Color::srgb(0.95, 0.28, 0.25)
        } else if pct <= 69.0 {
            Color::srgb(0.98, 0.68, 0.18)
        } else {
            Color::srgb(0.65, 0.90, 0.30)
        };
        (
            pct,
            format!("{pct:.0}% — {remaining} Candidates Open"),
            color,
        )
    }
}

pub(crate) fn button_system(mut p: JournalButtonParams) {
    let Ok(gg) = p.q_gg.single() else {
        error!("Journal: button_system running but MissionGoalEntity (GhostGuess) is missing!");
        return;
    };

    let mut clicked_ghost_type: Option<(GhostType, bool)> = None;
    let mut clicked_evidence_type: Option<(Evidence, bool)> = None;

    let shift_pressed = p.keyboard_input.pressed(KeyCode::ShiftLeft)
        || p.keyboard_input.pressed(KeyCode::ShiftRight);

    // --- 1. GATHER INPUTS ---
    for (interaction, _, _, _, tui_button) in &mut p.interaction_query {
        let is_locked = tui_button.computer_locked
            || matches!(tui_button.class, TruckButtonType::Evidence(ev) if gg.evidences_locked.contains(&ev));
        if tui_button.disabled || tui_button.hold_duration.is_some() || is_locked {
            continue;
        }

        if interaction.is_changed() && *interaction == Interaction::Pressed {
            match tui_button.class {
                TruckButtonType::Evidence(evidence_type) => {
                    clicked_evidence_type = Some((evidence_type, shift_pressed));
                }
                TruckButtonType::Ghost(ghost_type) => {
                    clicked_ghost_type = Some((ghost_type, shift_pressed));
                }
                _ => {
                    // For CraftRepellent, ExitTruck, EndMission: emit the event directly.
                    let truckui_event = match tui_button.class {
                        TruckButtonType::CraftRepellent => Some(TruckUIEvent::CraftRepellent),
                        TruckButtonType::ExitTruck => Some(TruckUIEvent::ExitTruck),
                        TruckButtonType::EndMission => Some(TruckUIEvent::EndMission),
                        _ => None,
                    };
                    if let Some(ev) = truckui_event {
                        p.ev_truckui.write(ev);
                    }
                }
            }
        }
    }

    // --- 2. SEND INTENTS TO AUTHORITY ---
    if let Some((evidence, discard)) = clicked_evidence_type {
        let mark_as_found = !discard && !gg.evidences_found.contains(&evidence);
        info!(
            "JOURNAL_UI_CLIENT: sending evidence toggle evidence={:?} discard={} mark_as_found={} local_guess ghost={:?} found={:?} missing={:?} discarded={:?}",
            evidence,
            discard,
            mark_as_found,
            gg.ghost_type,
            gg.evidences_found,
            gg.evidences_missing,
            gg.ghosts_discarded
        );
        p.ev_evidence_toggle.write(RequestJournalEvidenceToggle {
            evidence,
            discard,
            mark_as_found,
        });
    }
    if let Some((ghost_type, discard)) = clicked_ghost_type {
        let new_guess = if discard {
            Some(ghost_type)
        } else if gg.ghost_type == Some(ghost_type) {
            None
        } else {
            Some(ghost_type)
        };
        info!(
            "JOURNAL_UI_CLIENT: sending ghost toggle ghost={:?} discard={} resolved_guess={:?} local_guess found={:?} missing={:?} discarded={:?}",
            ghost_type,
            discard,
            new_guess,
            gg.evidences_found,
            gg.evidences_missing,
            gg.ghosts_discarded
        );
        p.ev_ghost_toggle.write(RequestJournalGhostToggle {
            discard,
            ghost_type: new_guess,
        });
    }

    // --- 3. CALCULATE DERIVED STATE ---
    let all_ghosts = p.difficulty.0.ghost_set().as_vec();
    let total_ghosts = all_ghosts.len();
    let possible_ghosts: Vec<GhostType> = all_ghosts
        .into_iter()
        .filter(|ghost_type: &GhostType| {
            let ghost_ev = ghost_type.evidences();
            let is_discarded = gg.ghosts_discarded.contains(ghost_type);

            !is_discarded
                && ghost_ev.is_superset(&gg.evidences_found)
                && ghost_ev.is_disjoint(&gg.evidences_missing)
        })
        .collect();

    let (certainty_pct, certainty_label, certainty_color) =
        formula_certainty_display(possible_ghosts.len(), total_ghosts);
    for (mut node, mut bg) in &mut p.q_certainty_fill {
        node.width = Val::Percent(certainty_pct);
        bg.0 = certainty_color;
    }
    for (mut text, mut color) in &mut p.q_certainty_label {
        text.0.clone_from(&certainty_label);
        color.0 = certainty_color;
    }

    // --- 4. UPDATE UI FROM STATE ---
    for (interaction_ref, mut bgcolor, mut border_color, children, mut tui_button) in
        &mut p.interaction_query
    {
        let interaction = *interaction_ref;

        match tui_button.class {
            TruckButtonType::Ghost(gh) => {
                if gg.ghosts_discarded.contains(&gh) {
                    tui_button.status = TruckButtonState::Discard;
                    tui_button.disabled = false;
                } else {
                    tui_button.disabled = !possible_ghosts.contains(&gh);
                    if gg.ghost_type == Some(gh) {
                        tui_button.status = TruckButtonState::Pressed;
                    } else {
                        tui_button.status = TruckButtonState::Off;
                    }
                }
            }
            TruckButtonType::Evidence(ev) => {
                tui_button.computer_locked = gg.evidences_locked.contains(&ev);

                // Secondary check: is the gear for this evidence even available?
                let gear_available = p
                    .difficulty
                    .0
                    .truck_gear()
                    .iter()
                    .filter_map(|gear_kind| Evidence::try_from(gear_kind).ok())
                    .any(|e| e == ev);

                if !gear_available {
                    tui_button.disabled = true;
                } else if gg.evidences_found.contains(&ev) {
                    tui_button.status = TruckButtonState::Pressed;
                    tui_button.disabled = false;
                } else if gg.evidences_missing.contains(&ev) {
                    tui_button.status = TruckButtonState::Discard;
                    tui_button.disabled = false;
                } else {
                    tui_button.status = TruckButtonState::Off;
                    let cannot_be_found = !possible_ghosts.is_empty()
                        && possible_ghosts
                            .iter()
                            .all(|g: &GhostType| !g.evidences().contains(&ev));
                    tui_button.disabled = cannot_be_found;
                }
            }
            TruckButtonType::CraftRepellent => {
                let can_craft = p.q_craft_tracker.single().is_ok_and(|t| t.can_craft());
                if let Some(target_ghost) = gg.ghost_type {
                    let mut already_has_flask = false;
                    let mut has_full_unused_flask = false;
                    if let Ok(player_gear) = p.q_gear.single() {
                        let slots = player_gear
                            .left_hand
                            .into_iter()
                            .chain(player_gear.right_hand)
                            .chain(player_gear.inventory.iter().copied());

                        for entity in slots {
                            if let Ok(flask) = p.q_flask.get(entity)
                                && !flask.active
                                && flask.liquid_content.is_some()
                                && flask.qty
                                    == ungearitems_core::components::repellentflask::RepellentFlask::MAX_QTY
                            {
                                has_full_unused_flask = true;
                                if flask.liquid_content == Some(target_ghost) {
                                    already_has_flask = true;
                                    break;
                                }
                            }
                        }
                    }
                    // Allow re-crafting a full unused flask even when remaining crafts is 0
                    // (matching server authority in `handle_craft_repellent_request`).
                    tui_button.disabled =
                        already_has_flask || (!can_craft && !has_full_unused_flask);
                } else {
                    tui_button.disabled = true;
                }
            }
            _ => {}
        }

        let current_interaction = if tui_button.disabled {
            Interaction::None
        } else {
            interaction
        };

        let mut textcolor = p.q_textcolor.get_mut(children[0]).unwrap();

        let current_border_color = {
            let color = match tui_button.class {
                TruckButtonType::Evidence(_) => match current_interaction {
                    Interaction::Pressed => colors::TRUCKUI_ACCENT3_COLOR,
                    Interaction::Hovered => colors::TRUCKUI_TEXT_COLOR,
                    Interaction::None => colors::TRUCKUI_ACCENT2_COLOR,
                },
                TruckButtonType::Ghost(_) => match current_interaction {
                    Interaction::Pressed => colors::TRUCKUI_ACCENT3_COLOR,
                    Interaction::Hovered => colors::TRUCKUI_ACCENT_COLOR,
                    Interaction::None => Color::NONE,
                },
                TruckButtonType::ExitTruck | TruckButtonType::CraftRepellent => {
                    match current_interaction {
                        Interaction::Pressed => colors::BUTTON_EXIT_TRUCK_TXTCOLOR,
                        Interaction::Hovered => colors::BUTTON_EXIT_TRUCK_TXTCOLOR,
                        Interaction::None => colors::BUTTON_EXIT_TRUCK_FGCOLOR,
                    }
                }
                TruckButtonType::EndMission => match current_interaction {
                    Interaction::Pressed => colors::BUTTON_END_MISSION_TXTCOLOR,
                    Interaction::Hovered => colors::BUTTON_END_MISSION_TXTCOLOR,
                    Interaction::None => colors::BUTTON_END_MISSION_FGCOLOR,
                },
            };
            let alpha_disabled = if tui_button.disabled { 0.05 } else { 1.0 };
            BorderColor::all(color.with_alpha(color.alpha() * alpha_disabled))
        };
        if !tui_button.blinking_hint_active {
            *border_color = current_border_color;
        }

        let current_bg_color = {
            let color = match tui_button.class {
                TruckButtonType::Evidence(_) => match tui_button.status {
                    TruckButtonState::Off => colors::TRUCKUI_BGCOLOR,
                    TruckButtonState::Pressed => Color::srgb(0.2, 0.8, 0.3),
                    TruckButtonState::Discard => colors::BUTTON_END_MISSION_FGCOLOR,
                },
                TruckButtonType::Ghost(_) => match tui_button.status {
                    TruckButtonState::Off => colors::TRUCKUI_BGCOLOR,
                    TruckButtonState::Pressed => Color::srgb(0.2, 0.8, 0.3),
                    TruckButtonState::Discard => colors::BUTTON_END_MISSION_FGCOLOR,
                },
                TruckButtonType::ExitTruck | TruckButtonType::CraftRepellent => {
                    match current_interaction {
                        Interaction::Pressed => colors::BUTTON_EXIT_TRUCK_FGCOLOR,
                        Interaction::Hovered => colors::BUTTON_EXIT_TRUCK_BGCOLOR,
                        Interaction::None => colors::BUTTON_EXIT_TRUCK_BGCOLOR,
                    }
                }
                TruckButtonType::EndMission => match current_interaction {
                    Interaction::Pressed => colors::BUTTON_END_MISSION_FGCOLOR,
                    Interaction::Hovered => colors::BUTTON_END_MISSION_BGCOLOR,
                    Interaction::None => colors::BUTTON_END_MISSION_BGCOLOR,
                },
            };
            let color = if tui_button.disabled {
                let color = color.with_alpha(color.alpha() * 0.5);
                color.with_luminance(color.luminance() * 0.5)
            } else {
                color
            };
            BackgroundColor(color)
        };
        *bgcolor = current_bg_color;

        let current_text_color = {
            let color = match tui_button.class {
                TruckButtonType::Evidence(_) => match tui_button.status {
                    TruckButtonState::Off => colors::TRUCKUI_TEXT_COLOR,
                    TruckButtonState::Pressed => Color::BLACK,
                    TruckButtonState::Discard => colors::TRUCKUI_TEXT_COLOR.with_alpha(0.5),
                },
                TruckButtonType::Ghost(_) => match tui_button.status {
                    TruckButtonState::Off => colors::TRUCKUI_TEXT_COLOR,
                    TruckButtonState::Pressed => Color::BLACK,
                    TruckButtonState::Discard => colors::TRUCKUI_TEXT_COLOR.with_alpha(0.5),
                },
                TruckButtonType::ExitTruck | TruckButtonType::CraftRepellent => {
                    colors::BUTTON_EXIT_TRUCK_TXTCOLOR
                }
                TruckButtonType::EndMission => colors::BUTTON_END_MISSION_TXTCOLOR,
            };
            let alpha_disabled = if tui_button.disabled { 0.1 } else { 1.0 };
            TextColor(color.with_alpha(color.alpha() * alpha_disabled))
        };
        textcolor.0 = current_text_color.0;
    }

    // Acknowledge hints (Evidence buttons)
    for (_, _, _, _, mut tui_button) in &mut p.interaction_query {
        if let TruckButtonType::Evidence(ev) = tui_button.class
            && gg.evidences_found.contains(&ev)
        {
            tui_button.blinking_hint_active = false;

            if let Some((hinted_evidence, _)) = p.walkie_play.evidence_hinted_not_logged_via_walkie
                && hinted_evidence == ev
            {
                const JOURNAL_HINT_THRESHOLD: u32 = 3;
                let ack_count = p
                    .profile_data
                    .times_evidence_acknowledged_in_journal
                    .entry(ev)
                    .or_insert(0);
                if *ack_count < JOURNAL_HINT_THRESHOLD {
                    *ack_count += 3; // Optimized: set it to threshold immediately
                    p.profile_data.set_changed();
                }
                p.walkie_play.clear_evidence_hint();
            }

            if let Some(potential_data) = &p.potential_id_timer.data
                && potential_data.evidence == ev
            {
                p.potential_id_timer.data = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::formula_certainty_display;
    use bevy::prelude::Color;

    #[test]
    fn formula_certainty_display_handles_bounds_and_colors() {
        let (pct44, label44, color44) = formula_certainty_display(44, 44);
        assert_eq!(pct44, 0.0);
        assert_eq!(label44, "0% — 44 Candidates Open");
        assert_eq!(color44, Color::srgb(0.95, 0.28, 0.25));

        let (pct22, label22, color22) = formula_certainty_display(22, 44);
        assert_eq!(pct22, 50.0);
        assert_eq!(label22, "50% — 22 Candidates Open");
        assert_eq!(color22, Color::srgb(0.98, 0.68, 0.18));

        let (pct3, label3, color3) = formula_certainty_display(3, 44);
        assert_eq!(pct3, 93.0);
        assert_eq!(label3, "93% — 3 Candidates Open");
        assert_eq!(color3, Color::srgb(0.65, 0.90, 0.30));

        let (pct1, label1, color1) = formula_certainty_display(1, 44);
        assert_eq!(pct1, 100.0);
        assert_eq!(label1, "100% — FORMULA LOCKED");
        assert_eq!(color1, Color::srgb(0.25, 0.72, 1.0));

        let (pct0, label0, color0) = formula_certainty_display(0, 44);
        assert_eq!(pct0, 0.0);
        assert_eq!(label0, "CONFLICT — CHECK NOTES");
        assert_eq!(color0, Color::srgb(0.95, 0.25, 0.25));

        let (pct_low, label_low, color_low) = formula_certainty_display(35, 44);
        assert_eq!(pct_low, 20.0);
        assert_eq!(label_low, "20% — 35 Candidates Open");
        assert_eq!(color_low, Color::srgb(0.95, 0.28, 0.25));
    }

    #[test]
    fn formula_certainty_display_handles_tutorial_total_10() {
        let (pct10, label10, color10) = formula_certainty_display(10, 10);
        assert_eq!(pct10, 0.0);
        assert_eq!(label10, "0% — 10 Candidates Open");
        assert_eq!(color10, Color::srgb(0.95, 0.28, 0.25));

        let (pct5, label5, color5) = formula_certainty_display(5, 10);
        assert_eq!(pct5, 50.0);
        assert_eq!(label5, "50% — 5 Candidates Open");
        assert_eq!(color5, Color::srgb(0.98, 0.68, 0.18));

        let (pct1, label1, color1) = formula_certainty_display(1, 10);
        assert_eq!(pct1, 100.0);
        assert_eq!(label1, "100% — FORMULA LOCKED");
        assert_eq!(color1, Color::srgb(0.25, 0.72, 1.0));
    }

    #[test]
    fn button_system_drives_computer_locked_from_ghost_guess_evidences_locked() {
        use super::*;
        let mut app = App::new();
        app.insert_resource(CurrentDifficulty::new(
            undifficulty_core::difficulty::Difficulty::StandardChallenge,
        ));
        app.init_resource::<ButtonInput<KeyCode>>();
        app.init_resource::<WalkiePlay>();
        app.init_resource::<PotentialIDTimer>();
        app.init_resource::<Time>();
        let tmp_path = std::env::temp_dir().join(format!(
            "unhaunter_journal_locked_test_{}.ron",
            std::process::id()
        ));
        let persistent_profile = Persistent::<PlayerProfileData>::builder()
            .name("test_profile")
            .format(bevy_persistent::StorageFormat::RonPrettyWithStructNames)
            .path(&tmp_path)
            .default(PlayerProfileData::default())
            .build()
            .expect("build persistent profile");
        app.insert_resource(persistent_profile);
        app.add_message::<RequestJournalEvidenceToggle>();
        app.add_message::<RequestJournalGhostToggle>();
        app.add_message::<TruckUIEvent>();
        app.add_systems(Update, button_system);

        let mut gg = GhostGuess::default();
        gg.evidences_locked.insert(Evidence::CPM500);
        gg.evidences_missing.insert(Evidence::CPM500);
        app.world_mut().spawn((MissionGoalEntity, gg));

        let locked_btn = app
            .world_mut()
            .spawn((
                Button,
                Interaction::None,
                BackgroundColor::default(),
                BorderColor::default(),
                TruckUIButton::from(TruckButtonType::Evidence(Evidence::CPM500)),
            ))
            .with_children(|p| {
                p.spawn(TextColor::default());
            })
            .id();
        let unlocked_btn = app
            .world_mut()
            .spawn((
                Button,
                Interaction::None,
                BackgroundColor::default(),
                BorderColor::default(),
                TruckUIButton::from(TruckButtonType::Evidence(Evidence::EMFLevel5)),
            ))
            .with_children(|p| {
                p.spawn(TextColor::default());
            })
            .id();

        app.update();
        let _ = std::fs::remove_file(&tmp_path);

        assert!(
            app.world()
                .get::<TruckUIButton>(locked_btn)
                .unwrap()
                .computer_locked
        );
        assert_eq!(
            app.world().get::<TruckUIButton>(locked_btn).unwrap().status,
            TruckButtonState::Discard
        );
        assert!(
            !app.world()
                .get::<TruckUIButton>(unlocked_btn)
                .unwrap()
                .computer_locked
        );
    }
}
