use crate::cluster::MatchCluster;
use anyhow::{Result, ensure};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{AudioSnapRequest, AutopilotGoal, TimelineEntry, TimelineEvent};

/// Run the Proof Gate 3 autonomous exploration & return-to-truck playtest.
pub async fn run_autopilot_run(
    map_filter: &str,
    target_rooms: usize,
    max_secs: f32,
    artifacts_dir: &Path,
    server_port: u16,
    agent_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    let mut cluster =
        MatchCluster::start_dedicated(server_bin, server_port, artifacts_dir).await?;
    cluster
        .spawn_client(game_bin, "client_a", agent_port, true)
        .await?;
    cluster
        .start_single_client_mission(Some(map_filter))
        .await?;

    let client = &cluster.clients[0].client;
    let initial_status = client
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(target_rooms),
            max_duration_secs: Some(max_secs),
            return_to_truck: true,
        })
        .await?;
    eprintln!(
        "[autopilot] started goal={:?} phase={}",
        initial_status.goal, initial_status.phase
    );

    let deadline = Instant::now() + Duration::from_secs_f32(max_secs + 45.0);
    let mut captured_inside = false;
    let mut inside_shot = None;
    let mut audio_snap = None;

    let final_status = loop {
        let status = client.get_autopilot().await?;
        eprintln!(
            "[autopilot] phase={} rooms={} tiles={} elapsed={:.1}s reflex={:?} note={}",
            status.phase,
            status.memory.visited_rooms.len(),
            status.memory.explored_tiles_count,
            status.elapsed_secs,
            status.reflex_active,
            status.last_note
        );

        if !captured_inside && !status.memory.visited_rooms.is_empty() {
            captured_inside = true;
            let shot_path = artifacts_dir.join("pg3_inside_house.png");
            inside_shot = Some(client.screenshot(&shot_path).await?);

            let ogg_path = artifacts_dir.join("pg3_inside_audio.ogg");
            let spec_path = artifacts_dir.join("pg3_inside_spectrogram.png");
            audio_snap = Some(
                client
                    .audio_snap(&AudioSnapRequest {
                        seconds: 5.0,
                        ogg_path: ogg_path.to_string_lossy().into_owned(),
                        spectrogram_path: Some(spec_path.to_string_lossy().into_owned()),
                        wav_path: None,
                    })
                    .await?,
            );
        }

        if status.completed {
            break status;
        }

        ensure!(
            Instant::now() < deadline,
            "autopilot timed out after {:.1}s (phase={}, rooms={}, tiles={}, note={})",
            max_secs + 45.0,
            status.phase,
            status.memory.visited_rooms.len(),
            status.memory.explored_tiles_count,
            status.last_note
        );

        tokio::time::sleep(Duration::from_secs(2)).await;
    };

    let truck_shot = client
        .screenshot(&artifacts_dir.join("pg3_returned_truck.png"))
        .await?;
    let final_perception = client.perception().await?;
    let timeline = client.timeline(None).await?;
    let timeline_path = artifacts_dir.join("timeline.json");
    std::fs::write(&timeline_path, serde_json::to_string_pretty(&timeline)?)?;

    eprintln!(
        "=== Mission Timeline ({} entries, mission_secs={:.1}s) ===",
        timeline.entries.len(),
        timeline.mission_secs
    );
    for entry in &timeline.entries {
        eprintln!("{}", format_timeline_line(entry));
    }

    ensure!(
        final_status.completed,
        "expected autopilot completed=true, got false"
    );
    ensure!(
        !final_status.memory.visited_rooms.is_empty(),
        "expected at least 1 visited room, got 0"
    );
    for r in &final_status.memory.visited_rooms {
        eprintln!(
            "[autopilot] room='{}' visits={} dwell={:.2}s min_temp={:?} max_temp={:?} max_emf={:?}",
            r.name, r.visits, r.dwell_secs, r.min_temp_c, r.max_temp_c, r.max_emf
        );
    }
    let swept_rooms = final_status
        .memory
        .visited_rooms
        .iter()
        .filter(|r| r.dwell_secs >= 4.0)
        .count();
    let has_sensor_reading = final_status
        .memory
        .visited_rooms
        .iter()
        .any(|r| r.min_temp_c.is_some() || r.max_emf.is_some());
    ensure!(
        final_status.memory.explored_tiles_count >= 10,
        "expected explored_tiles_count >= 10, got {}",
        final_status.memory.explored_tiles_count
    );

    let returned_to_truck = final_perception
        .player
        .as_ref()
        .is_some_and(|p| p.in_truck)
        || final_perception.in_game_ui.as_deref() == Some("Truck");
    ensure!(
        returned_to_truck,
        "expected player back in truck (in_truck={:?}, in_game_ui={:?})",
        final_perception.player.as_ref().map(|p| p.in_truck),
        final_perception.in_game_ui
    );

    if let Some(ref snap) = audio_snap {
        ensure!(
            snap.non_silent,
            "inside audio snap was silent (peak_dbfs={:.2}, rms_dbfs={:.2})",
            snap.peak_dbfs,
            snap.rms_dbfs
        );
    }

    cluster.assert_all_logs_clean()?;

    let summary = json!({
        "map": map_filter,
        "target_rooms": target_rooms,
        "swept_rooms": swept_rooms,
        "visited_rooms_met_target": swept_rooms >= target_rooms,
        "has_sensor_reading": has_sensor_reading,
        "autopilot": final_status,
        "final_in_truck": final_perception.player.as_ref().map(|p| p.in_truck),
        "final_in_game_ui": final_perception.in_game_ui,
        "inside_screenshot": inside_shot,
        "returned_truck_screenshot": truck_shot,
        "audio_snap": audio_snap,
        "timeline_entry_count": timeline.entries.len(),
        "timeline_path": timeline_path,
        "logs_clean": true,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);

    let has_room_changed = timeline
        .entries
        .iter()
        .any(|e| matches!(e.event, TimelineEvent::RoomChanged { .. }));
    let has_gear_or_truck = timeline.entries.iter().any(|e| {
        matches!(
            e.event,
            TimelineEvent::GearToggled { .. } | TimelineEvent::TruckEntered
        )
    });
    ensure!(
        has_room_changed,
        "expected timeline to contain at least one RoomChanged event"
    );
    ensure!(
        has_gear_or_truck,
        "expected timeline to contain at least one GearToggled or TruckEntered event"
    );

    ensure!(
        swept_rooms >= target_rooms,
        "expected at least {} rooms with dwell_secs >= 4.0, got {} (rooms={:?})",
        target_rooms,
        swept_rooms,
        final_status
            .memory
            .visited_rooms
            .iter()
            .map(|r| format!("{}:{:.2}s", r.name, r.dwell_secs))
            .collect::<Vec<_>>()
    );
    ensure!(
        has_sensor_reading,
        "expected at least one room with a real sensor reading (min_temp_c.is_some() || max_emf.is_some()), got {:?}",
        final_status.memory.visited_rooms
    );

    Ok(())
}

pub(crate) fn format_timeline_line(entry: &TimelineEntry) -> String {
    let ts = format!("[t={:5.1}s]", entry.mission_secs);
    match &entry.event {
        TimelineEvent::WalkieStarted {
            event,
            subtitle,
            ogg_path,
        } => format!(
            "{} walkie_started: {} ({}) \"{}\"",
            ts,
            event,
            ogg_path,
            truncate_line(subtitle, 72)
        ),
        TimelineEvent::WalkieEnded {
            event,
            duration_secs,
            ..
        } => format!(
            "{} walkie_ended: {} ({:.1}s)",
            ts, event, duration_secs
        ),
        TimelineEvent::WalkieInterrupted {
            event,
            reason,
            ..
        } => format!(
            "{} walkie_interrupted: {} ({})",
            ts, event, reason
        ),
        TimelineEvent::UiClick { label, kind } => {
            format!("{} ui_click: [{}] {}", ts, kind, label)
        }
        TimelineEvent::InventoryChanged {
            left_hand,
            right_hand,
            inventory,
        } => format!(
            "{} inventory_changed: L={} R={} bag=[{}]",
            ts,
            left_hand.as_deref().unwrap_or("-"),
            right_hand.as_deref().unwrap_or("-"),
            inventory.join(", ")
        ),
        TimelineEvent::GearToggled { slot, gear, is_on } => format!(
            "{} gear_toggled: {} ({}) -> {}",
            ts,
            gear,
            slot,
            if *is_on { "ON" } else { "OFF" }
        ),
        TimelineEvent::TruckEntered => format!("{} truck_entered", ts),
        TimelineEvent::TruckExited => format!("{} truck_exited", ts),
        TimelineEvent::JournalChanged {
            ghost_type,
            evidences_found,
            evidences_missing,
            ghosts_discarded_count,
        } => format!(
            "{} journal_changed: ghost={:?} found=[{}] missing=[{}] discarded={}",
            ts,
            ghost_type,
            evidences_found.join(", "),
            evidences_missing.join(", "),
            ghosts_discarded_count
        ),
        TimelineEvent::RepellentCrafted {
            crafted_count,
            max_crafts,
        } => format!(
            "{} repellent_crafted: {}/{}",
            ts, crafted_count, max_crafts
        ),
        TimelineEvent::RoomChanged {
            from,
            to,
            prev_dwell_secs,
        } => format!(
            "{} room_changed: {} -> {} (prev_dwell={:.1}s)",
            ts,
            from.as_deref().unwrap_or("<outside>"),
            to.as_deref().unwrap_or("<outside>"),
            prev_dwell_secs
        ),
        TimelineEvent::WorldInteraction {
            entity_bits,
            kind,
            label,
            state,
        } => format!(
            "{} world_interaction: {} '{}' ({}) -> {}",
            ts, kind, label, entity_bits, state
        ),
        TimelineEvent::HidingEntered => format!("{} hiding_entered", ts),
        TimelineEvent::HidingExited => format!("{} hiding_exited", ts),
        TimelineEvent::TemperatureThreshold {
            room,
            threshold_c,
            temp_c,
        } => format!(
            "{} temp_threshold: {} < {:.1}C (reading={:.1}C)",
            ts,
            room.as_deref().unwrap_or("<outside>"),
            threshold_c,
            temp_c
        ),
        TimelineEvent::RoomEmfPeak { room, emf_level } => format!(
            "{} room_emf_peak: {} EMF={:.1}",
            ts,
            room.as_deref().unwrap_or("<outside>"),
            emf_level
        ),
        TimelineEvent::ElectronicGlitchChanged { active, gear } => format!(
            "{} glitch_changed: {} -> {}",
            ts,
            gear,
            if *active { "ACTIVE" } else { "cleared" }
        ),
        TimelineEvent::HuntWarning { detail } => format!("{} hunt_warning: {}", ts, detail),
        TimelineEvent::HealthDamaged {
            delta,
            health_after,
        } => format!(
            "{} health_damaged: {:+.1} -> {:.1}",
            ts, delta, health_after
        ),
        TimelineEvent::SanityMilestone {
            threshold_pct,
            sanity,
        } => format!(
            "{} sanity_milestone: <{:.0}% (sanity={:.1})",
            ts, threshold_pct, sanity
        ),
        TimelineEvent::AsphyxiaChanged { active, acute } => format!(
            "{} asphyxia_changed: {} (acute={:.1})",
            ts,
            if *active { "ACTIVE" } else { "cleared" },
            acute
        ),
        TimelineEvent::SfxBurst {
            source,
            sound_file,
            count,
            first_mission_secs,
            last_mission_secs,
            max_volume,
        } => format!(
            "{} sfx_burst: [{}] {} x{} ({:.1}..{:.1}s vol={:.2})",
            ts, source, sound_file, count, first_mission_secs, last_mission_secs, max_volume
        ),
        TimelineEvent::AutopilotPhaseChanged { phase, note } => format!(
            "{} autopilot_phase: {} ({})",
            ts, phase, note
        ),
    }
}

fn truncate_line(s: &str, max_chars: usize) -> String {
    let single_line = s.replace('\n', " ");
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut out: String = single_line.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}
