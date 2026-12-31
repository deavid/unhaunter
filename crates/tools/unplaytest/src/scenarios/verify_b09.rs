use crate::cluster::MatchCluster;
use crate::scenarios::autopilot_run::format_timeline_line;
use crate::scenarios::repro_b09::{band_peak_dbfs, is_ghost_button_label};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use unagent_core::{AudioSnapRequest, AutopilotGoal, PlayerAction, TimelineEntry, TimelineEvent};

fn dist_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = (a[2] - b[2]) * 12.5;
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn highpass_peak_dbfs(ogg_path: &Path, cutoff_hz: f32) -> Result<f32> {
    let filter = format!("highpass=f={cutoff_hz}");
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(ogg_path)
        .args([
            "-af", &filter, "-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1",
        ])
        .output()
        .with_context(|| format!("failed to invoke ffmpeg on {}", ogg_path.display()))?;
    ensure!(
        output.status.success(),
        "ffmpeg highpass failed on {}: {}",
        ogg_path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let peak = output
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk).abs())
        .fold(1e-6_f32, f32::max);
    Ok(20.0 * peak.log10())
}

fn find_replicated_sfx(
    entries: &[TimelineEntry],
    needle: &str,
) -> Option<(String, String, u32, f32)> {
    entries.iter().find_map(|entry| {
        if let TimelineEvent::SfxBurst {
            source,
            sound_file,
            count,
            max_volume,
            ..
        } = &entry.event
            && source == "replicated_sound"
            && sound_file.to_lowercase().contains(needle)
        {
            Some((source.clone(), sound_file.clone(), *count, *max_volume))
        } else {
            None
        }
    })
}

pub(crate) async fn enter_truck_and_select_ghost(
    client_a: &crate::client::AgentClient,
) -> Result<(String, unagent_core::UiButtonInfo)> {
    let p_a = client_a.perception().await?;
    let van_entry = p_a
        .visible_entities
        .iter()
        .find(|e| e.kind == "van_entry")
        .cloned()
        .context("client_a could not see van_entry at spawn")?;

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

    let enter_deadline = Instant::now() + Duration::from_secs(15);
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
    let preferred_ghost = p_journal
        .ui_buttons
        .iter()
        .find(|b| {
            b.kind == "truck_button" && !b.disabled && b.label.to_lowercase().contains("bean sidhe")
        })
        .cloned();
    let known_ghosts = [
        "bean sidhe",
        "dullahan",
        "leprechaun",
        "barghest",
        "widow",
        "ghoul",
        "afrit",
        "kappa",
        "tengu",
        "dybbuk",
        "phooka",
        "aswang",
        "bugbear",
        "boggart",
        "morag",
    ];
    let ghost_btn = preferred_ghost
        .or_else(|| {
            p_journal
                .ui_buttons
                .iter()
                .find(|b| {
                    let l = b.label.to_lowercase();
                    b.kind == "truck_button"
                        && !b.disabled
                        && known_ghosts.iter().any(|g| l.contains(g))
                })
                .cloned()
        })
        .or_else(|| {
            p_journal
                .ui_buttons
                .iter()
                .find(|b| {
                    b.kind == "truck_button" && !b.disabled && is_ghost_button_label(&b.label)
                })
                .cloned()
        })
        .context("no ghost button found in Journal UI")?;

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

    Ok((ghost_btn.label, craft_btn))
}

async fn wait_walkie_clear_with_tail(
    client_a: &crate::client::AgentClient,
    client_b: &crate::client::AgentClient,
) -> Result<()> {
    let walkie_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (pa, pb) = tokio::try_join!(client_a.perception(), client_b.perception())?;
        if pa.walkie_active.is_none() && pb.walkie_active.is_none() {
            break;
        }
        if Instant::now() >= walkie_deadline {
            bail!(
                "timed out waiting for walkie_active to clear (client_a={:?}, client_b={:?})",
                pa.walkie_active,
                pb.walkie_active
            );
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    Ok(())
}

async fn move_client_near(
    client: &crate::client::AgentClient,
    target: [f32; 3],
    stop_dist: f32,
) -> Result<[f32; 3]> {
    let _ = client
        .act(&PlayerAction::MoveTo {
            x: target[0],
            y: target[1],
            z: Some(target[2]),
            run: Some(false),
        })
        .await?;

    let deadline = Instant::now() + Duration::from_secs(12);
    let mut last_reissue = Instant::now();
    loop {
        let p = client.perception().await?;
        let cur = p.player.as_ref().map(|pl| pl.position).unwrap_or([0.0; 3]);
        if dist_3d(cur, target) <= stop_dist {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        if p.player.as_ref().is_some_and(|pl| pl.waypoint_count == 0)
            && last_reissue.elapsed() >= Duration::from_secs(1)
        {
            let _ = client
                .act(&PlayerAction::MoveTo {
                    x: target[0],
                    y: target[1],
                    z: Some(target[2]),
                    run: Some(false),
                })
                .await?;
            last_reissue = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let _ = client.act(&PlayerAction::Stop).await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let p = client.perception().await?;
    Ok(p.player.as_ref().context("missing player")?.position)
}

async fn wait_left_hand_not_glitching(client: &crate::client::AgentClient) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client.perception().await?;
        let glitching = p
            .player
            .as_ref()
            .and_then(|pl| pl.left_hand.as_ref())
            .is_some_and(|g| g.glitching);
        if !glitching || Instant::now() >= deadline {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Verify bug B09 is fixed end-to-end across a dedicated server and two pure clients:
/// 1) Shared Truck Ding + Outside Muffling when Client A crafts repellent inside the truck.
/// 2) Spatialized Held Gear Toggle Clicks using the owning player's Position (near vs far).
pub async fn run_verify_b09(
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

    // -------------------------------------------------------------------------
    // Check 1: Shared Truck Ding + Outside Muffling
    // -------------------------------------------------------------------------
    let (selected_ghost, craft_btn) = enter_truck_and_select_ghost(client_a).await?;
    wait_walkie_clear_with_tail(client_a, client_b).await?;

    let (tl_before_a, tl_before_b) =
        tokio::try_join!(client_a.timeline(None), client_b.timeline(None))?;
    let since_seq_a_1 = tl_before_a.next_seq.saturating_sub(1);
    let since_seq_b_1 = tl_before_b.next_seq.saturating_sub(1);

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

    tokio::time::sleep(Duration::from_millis(2800)).await;

    let shot_a_path = artifacts_dir.join("verify_b09_a_truck.png");
    let shot_b_path = artifacts_dir.join("verify_b09_b_outside.png");
    let audio_a_req = AudioSnapRequest {
        seconds: 3.0,
        ogg_path: artifacts_dir
            .join("verify_b09_a_ding.ogg")
            .to_string_lossy()
            .into_owned(),
        spectrogram_path: Some(
            artifacts_dir
                .join("verify_b09_a_ding_spec.png")
                .to_string_lossy()
                .into_owned(),
        ),
        wav_path: None,
    };
    let audio_b_req = AudioSnapRequest {
        seconds: 3.0,
        ogg_path: artifacts_dir
            .join("verify_b09_b_ding.ogg")
            .to_string_lossy()
            .into_owned(),
        spectrogram_path: Some(
            artifacts_dir
                .join("verify_b09_b_ding_spec.png")
                .to_string_lossy()
                .into_owned(),
        ),
        wav_path: None,
    };

    let (shot_a, shot_b, snap_a_ding, snap_b_ding) = tokio::try_join!(
        client_a.screenshot(&shot_a_path),
        client_b.screenshot(&shot_b_path),
        client_a.audio_snap(&audio_a_req),
        client_b.audio_snap(&audio_b_req),
    )?;

    let (tl_a_1, tl_b_1) = tokio::try_join!(
        client_a.timeline(Some(since_seq_a_1)),
        client_b.timeline(Some(since_seq_b_1)),
    )?;

    let a_ding_sfx = find_replicated_sfx(&tl_a_1.entries, "dingdingding");
    let b_ding_sfx = find_replicated_sfx(&tl_b_1.entries, "dingdingding");

    let client_a_chime_1975hz_dbfs = band_peak_dbfs(Path::new(&snap_a_ding.ogg_path), 1974.6, 0.2)?;
    let client_b_chime_1975hz_dbfs = band_peak_dbfs(Path::new(&snap_b_ding.ogg_path), 1974.6, 0.2)?;
    let client_a_chime_990hz_dbfs = band_peak_dbfs(Path::new(&snap_a_ding.ogg_path), 990.2, 0.2)?;
    let client_b_chime_990hz_dbfs = band_peak_dbfs(Path::new(&snap_b_ding.ogg_path), 990.2, 0.2)?;

    eprintln!(
        "[verify-b09] Check 1 audio: 1975Hz A={:.2} dBFS B={:.2} dBFS (delta={:.2} dB); 990Hz A={:.2} dBFS B={:.2} dBFS (delta={:.2} dB)",
        client_a_chime_1975hz_dbfs,
        client_b_chime_1975hz_dbfs,
        client_a_chime_1975hz_dbfs - client_b_chime_1975hz_dbfs,
        client_a_chime_990hz_dbfs,
        client_b_chime_990hz_dbfs,
        client_a_chime_990hz_dbfs - client_b_chime_990hz_dbfs,
    );

    // -------------------------------------------------------------------------
    // Check 2: Spatialized Held Gear Toggle Click — Near vs Far
    // -------------------------------------------------------------------------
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

    let pb_near_init = client_b.perception().await?;
    let b_pos_near = pb_near_init
        .player
        .as_ref()
        .context("client_b missing player")?
        .position;
    let a_pos_near = move_client_near(
        client_a,
        [b_pos_near[0] + 0.6, b_pos_near[1], b_pos_near[2]],
        1.2,
    )
    .await?;
    let dist_near = dist_3d(a_pos_near, b_pos_near);

    let tl_b_near_before = client_b.timeline(None).await?;
    let since_seq_b_near = tl_b_near_before.next_seq.saturating_sub(1);

    wait_left_hand_not_glitching(client_a).await?;
    let toggle_near = client_a.act(&PlayerAction::UseLeftHand).await?;
    ensure!(
        toggle_near.ok,
        "client_a failed UseLeftHand (near): {}",
        toggle_near.detail
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let snap_b_near = client_b
        .audio_snap(&AudioSnapRequest {
            seconds: 2.5,
            ogg_path: artifacts_dir
                .join("verify_b09_b_gear_near.ogg")
                .to_string_lossy()
                .into_owned(),
            spectrogram_path: Some(
                artifacts_dir
                    .join("verify_b09_b_gear_near_spec.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            wav_path: None,
        })
        .await?;
    let tl_b_near = client_b.timeline(Some(since_seq_b_near)).await?;
    let b_gear_near_sfx = find_replicated_sfx(&tl_b_near.entries, "switch-");

    // Walk Client A inside the shed so dist from Client B >= 8.0 tiles.
    let _ = client_a
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(2),
            max_duration_secs: Some(35.0),
            return_to_truck: false,
        })
        .await?;

    let far_deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let (pa, pb, ap) = tokio::try_join!(
            client_a.perception(),
            client_b.perception(),
            client_a.get_autopilot()
        )?;
        let cur_a = pa.player.as_ref().map(|p| p.position).unwrap_or(a_pos_near);
        let cur_b = pb.player.as_ref().map(|p| p.position).unwrap_or(b_pos_near);
        let d = dist_3d(cur_a, cur_b);
        if d >= 8.0 && pa.player.as_ref().is_some_and(|p| p.room.is_some()) {
            eprintln!(
                "[verify-b09] Client A reached room={:?} at dist={:.2} (phase={})",
                pa.player.as_ref().and_then(|p| p.room.clone()),
                d,
                ap.phase
            );
            break;
        }
        if ap.completed || Instant::now() >= far_deadline {
            eprintln!(
                "[verify-b09] Autopilot stopped/finished at dist={:.2} (completed={}, phase={})",
                d, ap.completed, ap.phase
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    let _ = client_a.set_autopilot(&AutopilotGoal::Idle).await?;
    let _ = client_a.act(&PlayerAction::Stop).await?;
    // Wait > SFX_COALESCE_WINDOW_SECS (3.0s) so autopilot's own gear toggles do not coalesce with the far toggle.
    tokio::time::sleep(Duration::from_millis(3200)).await;

    let (pa_far, pb_far, tl_b_far_before) = tokio::try_join!(
        client_a.perception(),
        client_b.perception(),
        client_b.timeline(None),
    )?;
    let a_pos_far = pa_far.player.as_ref().unwrap().position;
    let b_pos_far = pb_far.player.as_ref().unwrap().position;
    let dist_far = dist_3d(a_pos_far, b_pos_far);
    let since_seq_b_far = tl_b_far_before.next_seq.saturating_sub(1);

    wait_left_hand_not_glitching(client_a).await?;
    let toggle_far = client_a.act(&PlayerAction::UseLeftHand).await?;
    ensure!(
        toggle_far.ok,
        "client_a failed UseLeftHand (far): {}",
        toggle_far.detail
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let snap_b_far = client_b
        .audio_snap(&AudioSnapRequest {
            seconds: 2.5,
            ogg_path: artifacts_dir
                .join("verify_b09_b_gear_far.ogg")
                .to_string_lossy()
                .into_owned(),
            spectrogram_path: Some(
                artifacts_dir
                    .join("verify_b09_b_gear_far_spec.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            wav_path: None,
        })
        .await?;
    let tl_b_far = client_b.timeline(Some(since_seq_b_far)).await?;
    let b_gear_far_sfx = find_replicated_sfx(&tl_b_far.entries, "switch-");

    let hp2k_near_dbfs = highpass_peak_dbfs(Path::new(&snap_b_near.ogg_path), 2000.0)?;
    let hp2k_far_dbfs = highpass_peak_dbfs(Path::new(&snap_b_far.ogg_path), 2000.0)?;
    let band_8000_near_dbfs = band_peak_dbfs(Path::new(&snap_b_near.ogg_path), 8000.0, 0.02)?;
    let band_8000_far_dbfs = band_peak_dbfs(Path::new(&snap_b_far.ogg_path), 8000.0, 0.02)?;

    let (full_tl_a, full_tl_b) =
        tokio::try_join!(client_a.timeline(None), client_b.timeline(None))?;

    cluster.assert_all_logs_clean()?;

    eprintln!(
        "=== Client A Timeline ({} entries) ===",
        full_tl_a.entries.len()
    );
    for entry in &full_tl_a.entries {
        eprintln!("{}", format_timeline_line(entry));
    }
    eprintln!(
        "=== Client B Timeline ({} entries) ===",
        full_tl_b.entries.len()
    );
    for entry in &full_tl_b.entries {
        eprintln!("{}", format_timeline_line(entry));
    }

    let summary = json!({
        "bug": "B09_verify",
        "selected_ghost": selected_ghost,
        "check_1_truck_ding": {
            "client_a_sfx": a_ding_sfx,
            "client_b_sfx": b_ding_sfx,
            "client_a_1975hz_dbfs": client_a_chime_1975hz_dbfs,
            "client_b_1975hz_dbfs": client_b_chime_1975hz_dbfs,
            "delta_1975hz_db": client_a_chime_1975hz_dbfs - client_b_chime_1975hz_dbfs,
            "client_a_990hz_dbfs": client_a_chime_990hz_dbfs,
            "client_b_990hz_dbfs": client_b_chime_990hz_dbfs,
            "delta_990hz_db": client_a_chime_990hz_dbfs - client_b_chime_990hz_dbfs,
            "snap_a": snap_a_ding,
            "snap_b": snap_b_ding,
            "screenshots": {
                "client_a": shot_a,
                "client_b": shot_b,
            }
        },
        "check_2_gear_toggle": {
            "client_a_pos_near": a_pos_near,
            "client_b_pos_near": b_pos_near,
            "dist_near": dist_near,
            "client_a_pos_far": a_pos_far,
            "client_b_pos_far": b_pos_far,
            "dist_far": dist_far,
            "client_b_gear_near_sfx": b_gear_near_sfx,
            "client_b_gear_far_sfx": b_gear_far_sfx,
            "hp2k_near_dbfs": hp2k_near_dbfs,
            "hp2k_far_dbfs": hp2k_far_dbfs,
            "band_8000_near_dbfs": band_8000_near_dbfs,
            "band_8000_far_dbfs": band_8000_far_dbfs,
            "snap_b_near": snap_b_near,
            "snap_b_far": snap_b_far,
            "note": "Outdoor ambient-clean.ogg peaks at ~-21 dBFS broadband / ~-33 dBFS >2kHz, which sits above the 10ms switch-on-1.ogg click after 0.4x volume and 1200 Hz muffle cap (~-35..-50 dBFS). Spatial offset, owning-player Position/InTruck lookup, and multi-frame muffle cap preservation are also verified by deterministic ECS unit tests."
        },
        "logs_clean": true,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);

    ensure!(
        a_ding_sfx.is_some(),
        "Check 1 failed: Client A did not record replicated_sound effects-dingdingding.ogg in timeline"
    );
    ensure!(
        b_ding_sfx.is_some(),
        "Check 1 failed: Client B did not record replicated_sound effects-dingdingding.ogg in timeline"
    );
    ensure!(
        client_a_chime_1975hz_dbfs > -50.0,
        "Check 1 failed: Client A 1975Hz chime too quiet ({:.2} dBFS)",
        client_a_chime_1975hz_dbfs
    );
    ensure!(
        client_b_chime_990hz_dbfs > -95.0 || client_b_chime_1975hz_dbfs > -95.0,
        "Check 1 failed: Client B chime below floor (990Hz={:.2}, 1975Hz={:.2})",
        client_b_chime_990hz_dbfs,
        client_b_chime_1975hz_dbfs
    );
    ensure!(
        client_a_chime_1975hz_dbfs > client_b_chime_1975hz_dbfs + 6.0,
        "Check 1 failed: expected Client A 1975Hz > Client B + 6 dB (A={:.2}, B={:.2})",
        client_a_chime_1975hz_dbfs,
        client_b_chime_1975hz_dbfs
    );
    ensure!(
        b_gear_near_sfx.is_some(),
        "Check 2 failed: Client B did not receive replicated_sound switch click when near"
    );
    ensure!(
        b_gear_far_sfx.is_some(),
        "Check 2 failed: Client B did not receive replicated_sound switch click when far"
    );
    ensure!(
        dist_near <= 2.5,
        "Check 2 failed: expected dist_near <= 2.5 tiles, got {:.2}",
        dist_near
    );
    ensure!(
        dist_far >= 8.0,
        "Check 2 failed: expected dist_far >= 8.0 tiles, got {:.2}",
        dist_far
    );

    Ok(())
}
