use crate::cluster::MatchCluster;
use crate::scenarios::autopilot_run::format_timeline_line;
use crate::scenarios::repro_b09::is_ghost_button_label;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{
    AudioSnapRequest, AutopilotGoal, PlayerAction, RoomMemorySummary, TimelineEntry, TimelineEvent,
};

async fn enter_truck_and_craft_wrong_repellent(
    client_a: &crate::client::AgentClient,
    preferred_ghost_name: Option<&str>,
) -> Result<String> {
    let p_a = client_a.perception().await?;
    let in_truck_already = p_a.in_game_ui.as_deref() == Some("Truck")
        || p_a.player.as_ref().is_some_and(|pl| pl.in_truck);

    if !in_truck_already {
        let van_entry = p_a
            .visible_entities
            .iter()
            .find(|e| e.kind == "van_entry")
            .cloned()
            .context("client_a could not see van_entry")?;

        let target_x = van_entry.position[0] + 1.0;
        let target_y = van_entry.position[1];
        let _ = client_a
            .act(&PlayerAction::MoveTo {
                x: target_x,
                y: target_y,
                z: None,
                run: Some(false),
            })
            .await?;

        let enter_deadline = Instant::now() + Duration::from_secs(25);
        let mut last_interact = Instant::now() - Duration::from_secs(5);
        loop {
            let p = client_a.perception().await?;
            if p.in_game_ui.as_deref() == Some("Truck")
                || p.player.as_ref().is_some_and(|pl| pl.in_truck)
            {
                break;
            }
            if Instant::now() >= enter_deadline {
                bail!(
                    "timed out waiting for client_a to enter Truck UI; in_game_ui={:?} pos={:?}",
                    p.in_game_ui,
                    p.player.as_ref().map(|pl| pl.position)
                );
            }
            let dist_to_van = p.player.as_ref().map(|pl| {
                let dx = pl.position[0] - van_entry.position[0];
                let dy = pl.position[1] - van_entry.position[1];
                (dx * dx + dy * dy).sqrt()
            });
            if dist_to_van.is_some_and(|d| d <= 1.6)
                && last_interact.elapsed() >= Duration::from_secs(1)
            {
                let _ = client_a
                    .act(&PlayerAction::Interact { entity_bits: None })
                    .await?;
                last_interact = Instant::now();
            } else if last_interact.elapsed() >= Duration::from_secs(4)
                && p.player.as_ref().is_none_or(|pl| pl.waypoint_count == 0)
            {
                let _ = client_a
                    .act(&PlayerAction::MoveTo {
                        x: target_x,
                        y: target_y,
                        z: None,
                        run: Some(false),
                    })
                    .await?;
                last_interact = Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    let journal_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Journal".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        journal_resp.ok,
        "client_a failed to click Journal tab: {}",
        journal_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    let p_journal = client_a.perception().await?;
    let ghost_btn = if let Some(pref) = preferred_ghost_name {
        let pref_l = pref.to_lowercase();
        p_journal
            .ui_buttons
            .iter()
            .find(|b| {
                b.kind == "truck_button" && !b.disabled && b.label.to_lowercase().contains(&pref_l)
            })
            .cloned()
    } else {
        None
    }
    .or_else(|| {
        p_journal
            .ui_buttons
            .iter()
            .find(|b| {
                b.kind == "truck_button"
                    && !b.disabled
                    && b.label.to_lowercase().contains("bean sidhe")
            })
            .cloned()
    })
    .or_else(|| {
        p_journal
            .ui_buttons
            .iter()
            .find(|b| b.kind == "truck_button" && !b.disabled && is_ghost_button_label(&b.label))
            .cloned()
    })
    .context("no ghost button found in Journal UI")?;

    if !ghost_btn.selected {
        let pick_ghost_resp = client_a
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(ghost_btn.entity_bits),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(
            pick_ghost_resp.ok,
            "client_a failed to click ghost button '{}': {}",
            ghost_btn.label,
            pick_ghost_resp.detail
        );
    }

    let craft_deadline = Instant::now() + Duration::from_secs(4);
    let craft_btn = loop {
        let p_craft = client_a.perception().await?;
        if let Some(btn) = p_craft.ui_buttons.iter().find(|b| {
            let l = b.label.to_lowercase();
            b.kind == "truck_button" && l.contains("craft") && !b.disabled
        }) {
            break btn.clone();
        }
        if Instant::now() >= craft_deadline {
            bail!(
                "Craft button stayed disabled after selecting '{}'",
                ghost_btn.label
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    let craft_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(craft_btn.entity_bits),
            label: None,
            hold_secs: Some(1.3),
        })
        .await?;
    ensure!(
        craft_resp.ok,
        "client_a failed to hold Craft Repellent: {}",
        craft_resp.detail
    );

    // Wait for server CraftRepellent replication to deliver RepellentFlask into client_a's gear.
    let flask_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client_a.perception().await?;
        let has_flask = p.player.as_ref().is_some_and(|pl| {
            pl.left_hand
                .as_ref()
                .is_some_and(|g| g.kind == "RepellentFlask")
                || pl
                    .right_hand
                    .as_ref()
                    .is_some_and(|g| g.kind == "RepellentFlask")
                || pl.inventory.iter().any(|g| g.kind == "RepellentFlask")
        });
        if has_flask {
            break;
        }
        if Instant::now() >= flask_deadline {
            bail!("timed out waiting for crafted RepellentFlask to replicate into client_a gear");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let exit_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Exit Truck".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        exit_resp.ok,
        "client_a failed to click Exit Truck: {}",
        exit_resp.detail
    );

    let exit_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pa = client_a.perception().await?;
        if pa.in_game_ui.as_deref() != Some("Truck")
            && pa.player.as_ref().is_some_and(|pl| !pl.in_truck)
        {
            break;
        }
        if Instant::now() >= exit_deadline {
            bail!("timed out waiting for client_a to exit truck");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    Ok(ghost_btn.label)
}

fn rank_ghost_room_candidates(rooms: &[RoomMemorySummary]) -> Vec<RoomMemorySummary> {
    let mut ranked = rooms.to_vec();
    ranked.sort_by(|a, b| {
        let b_emf = b.max_emf.unwrap_or(0.0);
        let a_emf = a.max_emf.unwrap_or(0.0);
        let a_temp = a.min_temp_c.unwrap_or(99.0);
        let b_temp = b.min_temp_c.unwrap_or(99.0);
        b.glitch_seen
            .cmp(&a.glitch_seen)
            .then_with(|| b_emf.total_cmp(&a_emf))
            .then_with(|| a_temp.total_cmp(&b_temp))
            .then_with(|| b.dwell_secs.total_cmp(&a.dwell_secs))
    });
    ranked
}

async fn equip_repellent_in_right_hand(client_a: &crate::client::AgentClient) -> Result<bool> {
    for _ in 0..5 {
        let p = client_a.perception().await?;
        let rh_is_repellent = p
            .player
            .as_ref()
            .and_then(|pl| pl.right_hand.as_ref())
            .is_some_and(|g| g.kind == "RepellentFlask");
        if rh_is_repellent {
            return Ok(true);
        }
        let _ = client_a
            .act(&PlayerAction::CycleInventory { prev: Some(false) })
            .await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(false)
}

fn find_walkie_started(
    entries: &[TimelineEntry],
    needle: &str,
) -> Option<(String, String, String)> {
    entries.iter().find_map(|entry| {
        if let TimelineEvent::WalkieStarted {
            event,
            subtitle,
            ogg_path,
        } = &entry.event
            && event.contains(needle)
        {
            Some((event.clone(), subtitle.clone(), ogg_path.clone()))
        } else {
            None
        }
    })
}

fn find_walkie_ended(entries: &[TimelineEntry], event_name: &str) -> Option<f32> {
    entries.iter().find_map(|entry| {
        if let TimelineEvent::WalkieEnded {
            event,
            duration_secs,
            ..
        } = &entry.event
            && event == event_name
        {
            Some(*duration_secs)
        } else {
            None
        }
    })
}

fn collect_walkie_interrupted(entries: &[TimelineEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|entry| {
            if let TimelineEvent::WalkieInterrupted { event, reason, .. } = &entry.event {
                Some(format!("{} ({})", event, reason))
            } else {
                None
            }
        })
        .collect()
}

/// Verify bug B15 (walkie-lady feedback dropped/cancelled in multiplayer) end-to-end across
/// a dedicated server and two pure clients:
/// - Client A crafts an incorrect repellent in the Truck UI, enters the house with Client B
///   following, sweeps rooms to locate the ghost room, and sprays the wrong repellent near
///   the ghost to trigger `IncorrectRepellentHint`.
/// - Captures `MissionTimeline` and exports Firewheel speaker audio + spectrogram.
pub async fn run_verify_b15(
    artifacts_dir: &Path,
    server_port: u16,
    agent_base_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    let mut cluster = MatchCluster::start_dedicated(server_bin, server_port, artifacts_dir).await?;
    cluster
        .spawn_client(game_bin, "client_a", agent_base_port, true)
        .await?;
    cluster
        .spawn_client(game_bin, "client_b", agent_base_port + 1, true)
        .await?;

    cluster.join_lobby_and_start_mission().await?;

    let client_a = &cluster.clients[0].client;
    let client_b = &cluster.clients[1].client;

    // Wait briefly so the mission-start walkie intro begins cleanly before crafting.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // Phase 1: Client A steps inside Whispering Shed just long enough to discover a room and
    // record van_entry, then stops before taking heavy ghost damage (keeping health >= 55).
    // Client B stays outside near the van so it remains alive to hear all walkie broadcasts.
    let _ = client_a
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(1),
            max_duration_secs: Some(8.0),
            return_to_truck: false,
        })
        .await?;

    let explore_deadline = Instant::now() + Duration::from_secs(25);
    let final_explore = loop {
        let status = client_a.get_autopilot().await?;
        if (!status.memory.visited_rooms.is_empty() && status.memory.known_van_entry.is_some())
            || status.completed
            || Instant::now() >= explore_deadline
        {
            break status;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let _ = client_a
        .set_autopilot(&AutopilotGoal::ReturnToTruck)
        .await?;
    let return_deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let p = client_a.perception().await?;
        if p.in_game_ui.as_deref() == Some("Truck")
            || p.player.as_ref().is_some_and(|pl| pl.in_truck)
        {
            break;
        }
        if Instant::now() >= return_deadline {
            bail!(
                "timed out returning client_a to truck after room discovery; pos={:?}",
                p.player.as_ref().map(|pl| pl.position)
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let _ = client_a.set_autopilot(&AutopilotGoal::Idle).await?;
    let _ = client_a.act(&PlayerAction::Stop).await?;

    let ranked_rooms = rank_ghost_room_candidates(&final_explore.memory.visited_rooms);
    eprintln!(
        "[verify-b15] visited rooms ranked: {:?}",
        ranked_rooms
            .iter()
            .map(|r| format!(
                "{}(temp={:?},emf={:?},glitch={})",
                r.name, r.min_temp_c, r.max_emf, r.glitch_seen
            ))
            .collect::<Vec<_>>()
    );
    ensure!(
        !ranked_rooms.is_empty(),
        "expected client_a to visit at least 1 room in Whispering Shed"
    );

    let candidate = &ranked_rooms[0];
    let anchor = candidate.anchor_pos;
    let seek_offsets = [
        [0.0_f32, 0.0_f32],
        [1.2, 0.0],
        [1.2, 1.2],
        [-0.8, 1.2],
        [0.0, -0.8],
    ];

    // Phase 2: Client A crafts Bean Sidhe (wrong) repellent via real Truck UI and exits truck.
    // Client B stays outside near the van so it remains alive to receive all walkie broadcasts.
    let selected_ghost =
        enter_truck_and_craft_wrong_repellent(client_a, Some("Bean Sidhe")).await?;
    eprintln!(
        "[verify-b15] client_a crafted repellent for '{}'",
        selected_ghost
    );

    // Phase 3: Navigate Client A into the top ghost room candidate with Flashlight OFF (so
    // survival_flee cannot bounce it back to the truck), equip RepellentFlask, locate the ghost,
    // and activate the wrong repellent inside the room.
    for _ in 0..4 {
        let is_on = client_a
            .perception()
            .await?
            .player
            .as_ref()
            .and_then(|pl| pl.left_hand.as_ref())
            .is_some_and(|g| g.is_on == Some(true));
        if !is_on {
            break;
        }
        let _ = client_a.act(&PlayerAction::UseLeftHand).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let _ = client_a
        .set_autopilot(&AutopilotGoal::InvestigateRoom {
            room_name: candidate.name.clone(),
            dwell_secs: 0.5,
        })
        .await?;

    let nav_deadline = Instant::now() + Duration::from_secs(35);
    let mut in_target_room = false;
    let mut last_door_interact = Instant::now() - Duration::from_secs(5);
    while Instant::now() < nav_deadline {
        let p = client_a.perception().await?;
        in_target_room = p
            .player
            .as_ref()
            .is_some_and(|pl| !pl.in_truck && pl.room.as_deref() == Some(candidate.name.as_str()));
        if in_target_room {
            break;
        }
        if last_door_interact.elapsed() >= Duration::from_secs(1)
            && let Some(closed_door) = p
                .visible_entities
                .iter()
                .find(|e| e.kind == "door" && e.is_open == Some(false) && e.distance <= 1.8)
        {
            let _ = client_a
                .act(&PlayerAction::Interact {
                    entity_bits: Some(closed_door.entity_bits),
                })
                .await?;
            last_door_interact = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = client_a.set_autopilot(&AutopilotGoal::Idle).await?;
    let _ = client_a.act(&PlayerAction::Stop).await?;
    if !in_target_room {
        let p = client_a.perception().await?;
        let ap = client_a.get_autopilot().await?;
        bail!(
            "client_a did not reach interior of '{}' within 35s (in_truck={:?}, room={:?}, pos={:?}, ap_phase={}, ap_note={})",
            candidate.name,
            p.player.as_ref().map(|pl| pl.in_truck),
            p.player.as_ref().and_then(|pl| pl.room.as_deref()),
            p.player.as_ref().map(|pl| pl.position),
            ap.phase,
            ap.last_note,
        );
    }

    let door_pos = client_a
        .perception()
        .await?
        .player
        .map(|pl| pl.position)
        .unwrap_or(anchor);
    let deep_probes = [
        [2.0_f32, 2.0_f32],
        [2.5, 0.5],
        [0.5, 2.5],
        [-2.0, 1.5],
        [1.5, -2.0],
    ];
    let mut start_pos = door_pos;
    for probe in deep_probes {
        let tx = door_pos[0] + probe[0];
        let ty = door_pos[1] + probe[1];
        let _ = client_a
            .act(&PlayerAction::MoveTo {
                x: tx,
                y: ty,
                z: Some(door_pos[2]),
                run: Some(false),
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let p = client_a.perception().await?;
        if let Some(pl) = p.player.as_ref()
            && pl.room.as_deref() == Some(candidate.name.as_str())
            && ((pl.position[0] - door_pos[0]).hypot(pl.position[1] - door_pos[1]) >= 1.2)
        {
            start_pos = pl.position;
            break;
        }
    }
    let _ = client_a.act(&PlayerAction::Stop).await?;

    ensure!(
        equip_repellent_in_right_hand(client_a).await?,
        "client_a could not equip RepellentFlask in '{}'",
        candidate.name
    );
    eprintln!(
        "[verify-b15] client_a settled inside '{}' at pos={:?} (door={:?})",
        candidate.name, start_pos, door_pos
    );

    // Patrol inside the room until inventory sensor glitches or ghost contact occurs.
    let seek_deadline = Instant::now() + Duration::from_secs(25);
    let mut seek_idx = 0usize;
    while Instant::now() < seek_deadline {
        let p = client_a.perception().await?;
        let in_room =
            p.player.as_ref().and_then(|pl| pl.room.as_deref()) == Some(candidate.name.as_str());
        let hp = p
            .player
            .as_ref()
            .and_then(|pl| pl.vitals.as_ref())
            .map(|v| v.health)
            .unwrap_or(100.0);
        let glitching = p.player.as_ref().is_some_and(|pl| {
            pl.left_hand.as_ref().is_some_and(|g| g.glitching)
                || pl.right_hand.as_ref().is_some_and(|g| g.glitching)
                || pl.inventory.iter().any(|g| g.glitching)
        });
        if in_room && (glitching || hp < 99.0) {
            eprintln!(
                "[verify-b15] ghost close inside '{}' (hp={:.1}, glitching={}); activating repellent",
                candidate.name, hp, glitching
            );
            break;
        }
        if !in_room {
            let _ = client_a
                .act(&PlayerAction::MoveTo {
                    x: start_pos[0],
                    y: start_pos[1],
                    z: Some(start_pos[2]),
                    run: Some(false),
                })
                .await?;
        } else if p.player.as_ref().is_none_or(|pl| pl.waypoint_count == 0) {
            let off = seek_offsets[seek_idx % seek_offsets.len()];
            seek_idx += 1;
            let _ = client_a
                .act(&PlayerAction::MoveTo {
                    x: start_pos[0] + off[0],
                    y: start_pos[1] + off[1],
                    z: Some(start_pos[2]),
                    run: Some(false),
                })
                .await?;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let spray_resp = client_a.act(&PlayerAction::UseRightHand).await?;
    eprintln!(
        "[verify-b15] sprayed '{}' in '{}' -> ok={} ({})",
        selected_ghost, candidate.name, spray_resp.ok, spray_resp.detail
    );
    let sprayed_room = Some(candidate.name.clone());

    // Spray inside the room for up to 10s (stopping cleanly if hp < 62 or empty) so client_a
    // survives back to the truck while repellent feedback plays out.
    let spray_deadline = Instant::now() + Duration::from_secs(10);
    let mut step_idx = 1usize;
    while Instant::now() < spray_deadline {
        let p = client_a.perception().await?;
        let rh_empty = p
            .player
            .as_ref()
            .and_then(|pl| pl.right_hand.as_ref())
            .and_then(|g| g.status_text.as_deref())
            .is_some_and(|st| {
                let lower = st.to_lowercase();
                lower.contains("flask empty")
                    || (lower.contains("empty") && !lower.contains("emptying"))
            });
        let hp = p
            .player
            .as_ref()
            .and_then(|pl| pl.vitals.as_ref())
            .map(|v| v.health)
            .unwrap_or(100.0);
        if rh_empty || hp < 62.0 {
            eprintln!(
                "[verify-b15] client_a stopping spray safely (empty={}, hp={:.1})",
                rh_empty, hp
            );
            break;
        }
        if p.player.as_ref().is_none_or(|pl| pl.waypoint_count == 0) {
            let off = seek_offsets[step_idx % seek_offsets.len()];
            step_idx += 1;
            let _ = client_a
                .act(&PlayerAction::MoveTo {
                    x: start_pos[0] + off[0],
                    y: start_pos[1] + off[1],
                    z: Some(start_pos[2]),
                    run: Some(false),
                })
                .await?;
        }
        tokio::time::sleep(Duration::from_millis(180)).await;
    }

    // Step directly outside toward van_entry, then use ReturnToTruck so client_a stays alive.
    if let Some(van) = final_explore.memory.known_van_entry {
        let _ = client_a
            .act(&PlayerAction::MoveTo {
                x: van[0] + 1.0,
                y: van[1],
                z: Some(van[2]),
                run: Some(true),
            })
            .await?;
        let exit_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < exit_deadline {
            let p = client_a.perception().await?;
            if p.player.as_ref().and_then(|pl| pl.room.as_deref()) != Some(candidate.name.as_str())
            {
                break;
            }
            if let Some(closed_door) = p
                .visible_entities
                .iter()
                .find(|e| e.kind == "door" && e.is_open == Some(false) && e.distance <= 1.8)
            {
                let _ = client_a
                    .act(&PlayerAction::Interact {
                        entity_bits: Some(closed_door.entity_bits),
                    })
                    .await?;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
    let _ = client_a
        .set_autopilot(&AutopilotGoal::ReturnToTruck)
        .await?;
    let retreat_deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < retreat_deadline {
        let p = client_a.perception().await?;
        if p.in_game_ui.as_deref() == Some("Truck")
            || p.player.as_ref().is_some_and(|pl| pl.in_truck)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = client_a.set_autopilot(&AutopilotGoal::Idle).await?;
    let _ = client_a.act(&PlayerAction::Stop).await?;

    // Wait for repellent feedback (`IncorrectRepellentHint` or `RepellentUsedTooFar`) to both
    // start and finish (`walkie_ended`) on BOTH clients, then immediately capture Firewheel audio
    // so the 12s audio ring buffer holds the full spoken walkie line.
    let find_feedback_started = |entries: &[TimelineEntry]| {
        find_walkie_started(entries, "IncorrectRepellentHint")
            .or_else(|| find_walkie_started(entries, "RepellentUsedTooFar"))
    };
    let wait_start_mission_secs = client_a.timeline(None).await?.mission_secs;
    let wait_deadline = Instant::now() + Duration::from_secs(180);
    let mut started_hint: Option<(String, String, String)> = None;
    while Instant::now() < wait_deadline {
        let (tl_a, tl_b) = tokio::try_join!(client_a.timeline(None), client_b.timeline(None))?;
        if started_hint.is_none() {
            started_hint = find_feedback_started(&tl_a.entries);
            if let Some((ref ev, ref sub, _)) = started_hint {
                eprintln!("[verify-b15] client_a started '{}': \"{}\"", ev, sub);
            }
        }
        if let Some((ref ev_name, _, _)) = started_hint
            && find_walkie_ended(&tl_a.entries, ev_name).is_some()
            && find_walkie_ended(&tl_b.entries, ev_name).is_some()
        {
            break;
        }
        if started_hint.is_none() && tl_a.mission_secs >= wait_start_mission_secs + 95.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    // Brief 600ms settle so Firewheel audio ring buffer includes the walkie outro cleanly.
    tokio::time::sleep(Duration::from_millis(600)).await;

    let shot_a_path = artifacts_dir.join("verify_b15_a.png");
    let shot_b_path = artifacts_dir.join("verify_b15_b.png");
    let audio_a_req = AudioSnapRequest {
        seconds: 12.0,
        ogg_path: artifacts_dir
            .join("verify_b15_a_walkie.ogg")
            .to_string_lossy()
            .into_owned(),
        spectrogram_path: Some(
            artifacts_dir
                .join("verify_b15_a_walkie_spec.png")
                .to_string_lossy()
                .into_owned(),
        ),
        wav_path: None,
    };
    let audio_b_req = AudioSnapRequest {
        seconds: 12.0,
        ogg_path: artifacts_dir
            .join("verify_b15_b_walkie.ogg")
            .to_string_lossy()
            .into_owned(),
        spectrogram_path: Some(
            artifacts_dir
                .join("verify_b15_b_walkie_spec.png")
                .to_string_lossy()
                .into_owned(),
        ),
        wav_path: None,
    };

    let (shot_a, shot_b, snap_a, snap_b, tl_a, tl_b) = tokio::try_join!(
        client_a.screenshot(&shot_a_path),
        client_b.screenshot(&shot_b_path),
        client_a.audio_snap(&audio_a_req),
        client_b.audio_snap(&audio_b_req),
        client_a.timeline(None),
        client_b.timeline(None),
    )?;

    std::fs::write(
        artifacts_dir.join("timeline_a.json"),
        serde_json::to_string_pretty(&tl_a)?,
    )?;
    std::fs::write(
        artifacts_dir.join("timeline_b.json"),
        serde_json::to_string_pretty(&tl_b)?,
    )?;

    eprintln!("=== Client A Timeline ({} entries) ===", tl_a.entries.len());
    for entry in &tl_a.entries {
        eprintln!("{}", format_timeline_line(entry));
    }
    eprintln!("=== Client B Timeline ({} entries) ===", tl_b.entries.len());
    for entry in &tl_b.entries {
        eprintln!("{}", format_timeline_line(entry));
    }

    cluster.assert_all_logs_clean()?;

    let a_started = find_feedback_started(&tl_a.entries);
    let b_started = find_feedback_started(&tl_b.entries);
    let a_ended = a_started
        .as_ref()
        .and_then(|(ev, _, _)| find_walkie_ended(&tl_a.entries, ev));
    let b_ended = b_started
        .as_ref()
        .and_then(|(ev, _, _)| find_walkie_ended(&tl_b.entries, ev));
    let a_interrupted = collect_walkie_interrupted(&tl_a.entries);
    let b_interrupted = collect_walkie_interrupted(&tl_b.entries);

    let a_journal_missing: Vec<Vec<String>> = tl_a
        .entries
        .iter()
        .filter_map(|e| {
            if let TimelineEvent::JournalChanged {
                evidences_missing, ..
            } = &e.event
            {
                Some(evidences_missing.clone())
            } else {
                None
            }
        })
        .collect();

    let summary = json!({
        "bug": "B15_verify",
        "selected_ghost": selected_ghost,
        "sprayed_room": sprayed_room,
        "client_a_walkie_started": a_started,
        "client_a_walkie_ended_secs": a_ended,
        "client_b_walkie_started": b_started,
        "client_b_walkie_ended_secs": b_ended,
        "client_a_walkie_interrupted": a_interrupted,
        "client_b_walkie_interrupted": b_interrupted,
        "client_a_journal_missing_history": a_journal_missing,
        "audio_snap_a": snap_a,
        "audio_snap_b": snap_b,
        "screenshots": {
            "client_a": shot_a,
            "client_b": shot_b,
        },
        "logs_clean": true,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);

    ensure!(
        a_interrupted.is_empty(),
        "Client A recorded walkie_interrupted events: {:?}",
        a_interrupted
    );
    ensure!(
        b_interrupted.is_empty(),
        "Client B recorded walkie_interrupted events: {:?}",
        b_interrupted
    );
    let (a_ev, a_sub, _) = a_started.context(
        "Client A did not receive repellent walkie_started (IncorrectRepellentHint/RepellentUsedTooFar) in MissionTimeline",
    )?;
    ensure!(
        !a_sub.trim().is_empty() && !a_sub.contains("Missing subtitle"),
        "Client A walkie subtitle was empty/missing: {:?}",
        a_sub
    );
    let a_dur = a_ended.with_context(|| {
        format!(
            "Client A walkie '{}' did not complete with walkie_ended",
            a_ev
        )
    })?;
    ensure!(
        a_dur >= 3.0,
        "Client A walkie '{}' duration {:.2}s collapsed prematurely (< 3.0s)",
        a_ev,
        a_dur
    );
    let (b_ev, b_sub, _) = b_started.context(
        "Client B did not receive repellent walkie_started (IncorrectRepellentHint/RepellentUsedTooFar) in MissionTimeline",
    )?;
    ensure!(
        !b_sub.trim().is_empty() && !b_sub.contains("Missing subtitle"),
        "Client B walkie subtitle was empty/missing: {:?}",
        b_sub
    );
    let b_dur = b_ended.with_context(|| {
        format!(
            "Client B walkie '{}' did not complete with walkie_ended",
            b_ev
        )
    })?;
    ensure!(
        b_dur >= 3.0,
        "Client B walkie '{}' duration {:.2}s collapsed prematurely (< 3.0s)",
        b_ev,
        b_dur
    );
    ensure!(
        snap_a.non_silent,
        "Client A Firewheel audio snap was silent (peak={:.2}, rms={:.2})",
        snap_a.peak_dbfs,
        snap_a.rms_dbfs
    );
    ensure!(
        snap_b.non_silent,
        "Client B Firewheel audio snap was silent (peak={:.2}, rms={:.2})",
        snap_b.peak_dbfs,
        snap_b.rms_dbfs
    );
    if a_ev.contains("IncorrectRepellentHint") {
        ensure!(
            a_journal_missing.last().is_some_and(|m| !m.is_empty()),
            "Expected JournalChanged to persist discarded evidence in evidences_missing, history={:?}",
            a_journal_missing
        );
    }

    Ok(())
}
