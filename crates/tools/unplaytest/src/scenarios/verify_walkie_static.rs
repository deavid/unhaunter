use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use crate::process::{ManagedProcess, assert_no_panics, write_uuid_file};
use crate::scenarios::repro_b09::is_ghost_button_label;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{AudioSnapRequest, AutopilotGoal, PlayerAction, TimelineEntry, TimelineEvent};

fn has_static_redaction(subtitle: &str) -> bool {
    subtitle.contains("...ksshh...") || subtitle.contains("---")
}

fn find_walkie_started_after(
    entries: &[TimelineEntry],
    min_seq: u64,
) -> Option<(u64, String, String, String)> {
    entries.iter().find_map(|e| {
        if e.seq > min_seq
            && let TimelineEvent::WalkieStarted {
                event,
                subtitle,
                ogg_path,
            } = &e.event
        {
            Some((e.seq, event.clone(), subtitle.clone(), ogg_path.clone()))
        } else {
            None
        }
    })
}

fn find_walkie_started_matching(
    entries: &[TimelineEntry],
    event_name: &str,
    min_seq: u64,
) -> Option<(u64, String, String)> {
    entries.iter().find_map(|e| {
        if e.seq > min_seq
            && let TimelineEvent::WalkieStarted {
                event,
                subtitle,
                ogg_path,
            } = &e.event
            && event == event_name
        {
            Some((e.seq, subtitle.clone(), ogg_path.clone()))
        } else {
            None
        }
    })
}

fn find_walkie_ended_after(
    entries: &[TimelineEntry],
    event_name: &str,
    min_seq: u64,
) -> Option<(u64, String, f32)> {
    entries.iter().find_map(|e| {
        if e.seq > min_seq
            && let TimelineEvent::WalkieEnded {
                event,
                subtitle,
                duration_secs,
            } = &e.event
            && event == event_name
        {
            Some((e.seq, subtitle.clone(), *duration_secs))
        } else {
            None
        }
    })
}

fn count_flat_audio_zzt_bursts(entries: &[TimelineEntry], min_seq: u64) -> u32 {
    entries
        .iter()
        .filter_map(|e| {
            if e.seq > min_seq
                && let TimelineEvent::SfxBurst {
                    source,
                    sound_file,
                    count,
                    ..
                } = &e.event
                && source == "flat_audio"
                && (sound_file.contains("radio-on-zzt") || sound_file.contains("radio-off-zzt"))
            {
                Some(*count)
            } else {
                None
            }
        })
        .sum()
}

async fn wait_for_button(client: &AgentClient, needle: &str, timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let needle_lower = needle.to_lowercase();
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains(&needle_lower))
        {
            return Ok(btn.label.clone());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for button containing '{needle}'");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn enter_dark_room(client: &AgentClient, label: &str) -> Result<String> {
    let _ = client
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(1),
            max_duration_secs: Some(30.0),
            return_to_truck: false,
        })
        .await?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let p = client.perception().await?;
        if let Some(room) = p.player.as_ref().and_then(|pl| pl.room.clone()) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            let _ = client.act(&PlayerAction::Stop).await;
            let p_now = client.perception().await?;
            if p_now
                .player
                .as_ref()
                .and_then(|pl| pl.left_hand.as_ref())
                .and_then(|g| g.is_on)
                == Some(true)
            {
                let _ = client.act(&PlayerAction::UseLeftHand).await;
            }
            println!("[verify-walkie-static] {label} settled inside room '{room}'");
            return Ok(room);
        }
        if Instant::now() >= deadline {
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            bail!("timed out waiting for {label} to enter a room");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn select_difficulty_and_start_two_clients(
    cluster: &MatchCluster,
    difficulty_label: &str,
    map_filter: &str,
) -> Result<()> {
    let client_a = &cluster.clients[0].client;
    let client_b = &cluster.clients[1].client;

    let click_lobby = PlayerAction::ClickButton {
        entity_bits: None,
        label: Some("Multiplayer Lobby".to_string()),
        hold_secs: None,
    };

    let resp_a = client_a.act(&click_lobby).await?;
    ensure!(resp_a.ok, "client_a failed Lobby click: {}", resp_a.detail);
    client_a
        .wait_ui_context("Lobby", Duration::from_secs(30))
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let resp_b = client_b.act(&click_lobby).await?;
    ensure!(resp_b.ok, "client_b failed Lobby click: {}", resp_b.detail);
    client_b
        .wait_ui_context("Lobby", Duration::from_secs(30))
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let select_diff_deadline = Instant::now() + Duration::from_secs(15);
    let select_diff_btn = loop {
        let p = client_a.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains("select difficulty"))
        {
            break btn.clone();
        }
        if Instant::now() >= select_diff_deadline {
            bail!("timed out waiting for 'Select Difficulty' button in Lobby");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let open_diff_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(select_diff_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        open_diff_resp.ok,
        "failed to open difficulty selector: {}",
        open_diff_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(400)).await;

    let diff_needle = difficulty_label.to_lowercase();
    let diff_deadline = Instant::now() + Duration::from_secs(10);
    let diff_btn = loop {
        let p = client_a.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains(&diff_needle))
        {
            break btn.clone();
        }
        if Instant::now() >= diff_deadline {
            bail!("timed out waiting for difficulty choice '{difficulty_label}'");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let pick_diff_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(diff_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        pick_diff_resp.ok,
        "failed to pick difficulty '{}': {}",
        diff_btn.label,
        pick_diff_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(400)).await;

    cluster
        .select_map_and_start_mission(Some(map_filter))
        .await?;
    let timeout = Duration::from_secs(60);
    tokio::try_join!(
        client_a.wait_in_game_ready(timeout),
        client_b.wait_in_game_ready(timeout),
    )?;
    Ok(())
}

async fn enter_truck(client: &AgentClient) -> Result<()> {
    let p_cur = client.perception().await?;
    if p_cur.in_game_ui.as_deref() == Some("Truck")
        || p_cur.player.as_ref().is_some_and(|pl| pl.in_truck)
    {
        return Ok(());
    }

    let van_entry = p_cur
        .visible_entities
        .iter()
        .find(|e| e.kind == "van_entry")
        .cloned()
        .context("client could not see van_entry")?;

    let _ = client
        .act(&PlayerAction::MoveTo {
            x: van_entry.position[0] + 1.0,
            y: van_entry.position[1],
            z: None,
            run: Some(false),
        })
        .await?;

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last_interact = Instant::now() - Duration::from_secs(5);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() == Some("Truck")
            || p.player.as_ref().is_some_and(|pl| pl.in_truck)
        {
            tokio::time::sleep(Duration::from_millis(400)).await;
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out entering Truck; in_game_ui={:?} pos={:?}",
                p.in_game_ui,
                p.player.as_ref().map(|pl| pl.position)
            );
        }
        let dist = p.player.as_ref().map(|pl| {
            let dx = pl.position[0] - van_entry.position[0];
            let dy = pl.position[1] - van_entry.position[1];
            (dx * dx + dy * dy).sqrt()
        });
        if dist.is_some_and(|d| d <= 1.6) && last_interact.elapsed() >= Duration::from_secs(1) {
            let _ = client
                .act(&PlayerAction::Interact { entity_bits: None })
                .await?;
            last_interact = Instant::now();
        } else if last_interact.elapsed() >= Duration::from_secs(4)
            && p.player.as_ref().is_none_or(|pl| pl.waypoint_count == 0)
        {
            let _ = client
                .act(&PlayerAction::MoveTo {
                    x: van_entry.position[0] + 1.0,
                    y: van_entry.position[1],
                    z: None,
                    run: Some(false),
                })
                .await?;
            last_interact = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn craft_repellent_and_exit_truck(client: &AgentClient) -> Result<()> {
    enter_truck(client).await?;

    let journal_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Journal".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        journal_resp.ok,
        "failed to click Journal tab: {}",
        journal_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(400)).await;

    let p_journal = client.perception().await?;
    let ghost_btn = p_journal
        .ui_buttons
        .iter()
        .find(|b| b.kind == "truck_button" && !b.disabled && is_ghost_button_label(&b.label))
        .cloned()
        .context("no ghost button found in Journal UI")?;

    if !ghost_btn.selected {
        let pick_resp = client
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(ghost_btn.entity_bits),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(
            pick_resp.ok,
            "failed to pick ghost button: {}",
            pick_resp.detail
        );
    }

    let craft_deadline = Instant::now() + Duration::from_secs(4);
    let craft_btn = loop {
        let p = client.perception().await?;
        if let Some(btn) = p.ui_buttons.iter().find(|b| {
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

    let craft_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(craft_btn.entity_bits),
            label: None,
            hold_secs: Some(1.3),
        })
        .await?;
    ensure!(
        craft_resp.ok,
        "failed to hold Craft Repellent: {}",
        craft_resp.detail
    );

    let flask_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let p = client.perception().await?;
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
            bail!("timed out waiting for RepellentFlask in client gear");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let exit_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Exit Truck".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        exit_resp.ok,
        "failed to click Exit Truck: {}",
        exit_resp.detail
    );

    let exit_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() != Some("Truck")
            && p.player.as_ref().is_some_and(|pl| !pl.in_truck)
        {
            break;
        }
        if Instant::now() >= exit_deadline {
            bail!("timed out waiting to exit truck");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

/// End-to-end verification for Spec 03 §2 — Walkie-Talkie Hunt Static:
/// 1. Phase A (Calm Solo Tutorial Chapter 1): walkie plays with crystal-clear ungarbled
///    subtitle and clean Firewheel audio.
/// 2. Phase B (High interference `UNHAUNTER_TEST_FORCE_HIGH_AGITATION=1`, 2-client MP):
///    - Indoors (`Without<InTruck>`): Client A triggers `HasRepellentEntersLocation` (or indoor
///      line) with static redaction (`...ksshh...` / `---`), `radio-*-zzt` bursts, and
///      Firewheel speaker capture.
///    - Inside truck (`With<InTruck>`): Client B receives the same broadcast crystal clear
///      without redaction.
pub async fn run_verify_walkie_static(
    artifacts_dir: &Path,
    server_port: u16,
    agent_base_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    std::fs::create_dir_all(artifacts_dir)?;

    // --- Phase A: Calm baseline (Solo Campaign Tutorial Chapter 1 -> crystal clear) ---
    let calm_dir = artifacts_dir.join("calm");
    std::fs::create_dir_all(&calm_dir)?;
    println!(
        "[verify-walkie-static] Phase A (calm): launching Solo Tutorial Chapter 1 on port {agent_base_port}"
    );
    let (calm_event, calm_subtitle, calm_snap, calm_zzt_bursts) = {
        let log_path = calm_dir.join("calm_client.log");
        let uuid_file = calm_dir.join("calm_id.txt");
        write_uuid_file(&uuid_file)?;
        let repo_root = std::env::current_dir()?;
        let asset_root = repo_root.to_string_lossy().into_owned();
        let args = vec![
            "-a".to_string(),
            "-s".to_string(),
            "-screen 0 1280x800x24".to_string(),
            game_bin.to_string_lossy().into_owned(),
            "--free-agency-gear".to_string(),
            "--installation-id-file".to_string(),
            uuid_file.to_string_lossy().into_owned(),
            "--agent-port".to_string(),
            agent_base_port.to_string(),
            "--agent-audio-capture".to_string(),
        ];
        let _proc = ManagedProcess::spawn_with_options(
            "calm_client",
            "xvfb-run",
            &args,
            &log_path,
            Some(&repo_root),
            &[("BEVY_ASSET_ROOT", asset_root.as_str())],
        )?;
        let client = AgentClient::new(agent_base_port);
        client.wait_health(Duration::from_secs(60)).await?;

        let campaign_label = wait_for_button(&client, "Campaign", Duration::from_secs(30)).await?;
        client
            .act(&PlayerAction::ClickButton {
                entity_bits: None,
                label: Some(campaign_label),
                hold_secs: None,
            })
            .await?;
        let shed_label =
            wait_for_button(&client, "The Whispering Shed", Duration::from_secs(25)).await?;
        client
            .act(&PlayerAction::ClickButton {
                entity_bits: None,
                label: Some(shed_label),
                hold_secs: None,
            })
            .await?;
        client.wait_in_game_ready(Duration::from_secs(45)).await?;

        let _room = enter_dark_room(&client, "Phase A calm_client").await?;

        let deadline = Instant::now() + Duration::from_secs(30);
        let (start_seq, ev, sub) = loop {
            let tl = client.timeline(Some(0)).await?;
            if let Some((seq, ev, sub, _)) = find_walkie_started_after(&tl.entries, 0) {
                break (seq, ev, sub);
            }
            if Instant::now() >= deadline {
                bail!("Phase A: timed out waiting for calm WalkieStarted");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };

        println!("[verify-walkie-static] Phase A WalkieStarted: {ev} => {sub:?}");
        ensure!(
            !sub.trim().is_empty() && !has_static_redaction(&sub),
            "expected calm walkie subtitle to be ungarbled, got {sub:?}"
        );

        let calm_png = artifacts_dir.join("calm_walkie.png");
        let _ = client.screenshot(&calm_png).await?;
        tokio::time::sleep(Duration::from_millis(1200)).await;

        let calm_ogg = artifacts_dir.join("calm_walkie.ogg");
        let calm_spec = artifacts_dir.join("calm_walkie_spec.png");
        let snap = client
            .audio_snap(&AudioSnapRequest {
                seconds: 3.0,
                ogg_path: calm_ogg.to_string_lossy().into_owned(),
                spectrogram_path: Some(calm_spec.to_string_lossy().into_owned()),
                wav_path: None,
            })
            .await?;
        ensure!(snap.non_silent, "Phase A calm walkie audio snap was silent");

        let end_deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let tl = client.timeline(Some(0)).await?;
            if find_walkie_ended_after(&tl.entries, &ev, start_seq).is_some() {
                break;
            }
            if Instant::now() >= end_deadline {
                bail!("Phase A: timed out waiting for calm WalkieEnded for {ev}");
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let tl_final = client.timeline(Some(0)).await?;
        let zzt_bursts = count_flat_audio_zzt_bursts(&tl_final.entries, 0);
        assert_no_panics(&log_path)?;
        (ev, sub, snap, zzt_bursts)
    };

    tokio::time::sleep(Duration::from_millis(500)).await;

    // --- Phase B: High interference (indoors Without<InTruck> vs InTruck) ---
    let high_dir = artifacts_dir.join("high_static");
    std::fs::create_dir_all(&high_dir)?;
    let envs = [("UNHAUNTER_TEST_FORCE_HIGH_AGITATION", "1")];
    println!(
        "[verify-walkie-static] Phase B (high static): starting dedicated server on port {server_port}"
    );

    let mut cluster =
        MatchCluster::start_dedicated_with_envs(server_bin, server_port, &high_dir, &envs).await?;
    cluster
        .spawn_client_with_env(game_bin, "client_a", agent_base_port + 1, true, &envs)
        .await?;
    cluster
        .spawn_client_with_env(game_bin, "client_b", agent_base_port + 2, true, &envs)
        .await?;
    select_difficulty_and_start_two_clients(&cluster, "Standard Challenge", "whispering shed")
        .await?;

    let client_a = &cluster.clients[0].client;
    let client_b = &cluster.clients[1].client;

    // Move client_b into Truck (InTruck), and have client_a craft a RepellentFlask so entering
    // Whispering Shed immediately triggers HasRepellentEntersLocation while alive!
    enter_truck(client_b).await?;
    println!("[verify-walkie-static] Phase B client_b entered Truck");
    craft_repellent_and_exit_truck(client_a).await?;
    println!("[verify-walkie-static] Phase B client_a crafted RepellentFlask and exited Truck");

    let room_name = enter_dark_room(client_a, "Phase B client_a").await?;

    let indoor_deadline = Instant::now() + Duration::from_secs(20);
    let (indoor_seq_a, indoor_ev_a, indoor_sub_a) = loop {
        let tl = client_a.timeline(Some(0)).await?;
        if let Some((seq, ev, sub, _)) = find_walkie_started_after(&tl.entries, 0) {
            break (seq, ev, sub);
        }
        if Instant::now() >= indoor_deadline {
            bail!("Phase B: timed out waiting for indoor WalkieStarted in '{room_name}'");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    println!(
        "[verify-walkie-static] Phase B client_a indoors WalkieStarted: {indoor_ev_a} => {indoor_sub_a:?}"
    );
    ensure!(
        has_static_redaction(&indoor_sub_a),
        "expected client_a indoors subtitle for {indoor_ev_a} to have static redaction, got {indoor_sub_a:?}"
    );

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let indoors_png = artifacts_dir.join("indoors_static.png");
    let _ = client_a.screenshot(&indoors_png).await?;
    let indoors_ogg = artifacts_dir.join("indoors_static.ogg");
    let indoors_spec = artifacts_dir.join("indoors_static_spec.png");
    let indoors_snap = client_a
        .audio_snap(&AudioSnapRequest {
            seconds: 3.0,
            ogg_path: indoors_ogg.to_string_lossy().into_owned(),
            spectrogram_path: Some(indoors_spec.to_string_lossy().into_owned()),
            wav_path: None,
        })
        .await?;
    ensure!(
        indoors_snap.non_silent,
        "Phase B client_a indoors audio snap was silent"
    );

    // Verify client_b (With<InTruck>) received the SAME broadcast crystal clear!
    let truck_deadline = Instant::now() + Duration::from_secs(10);
    let (_, truck_sub_b, _) = loop {
        let tl_b = client_b.timeline(Some(0)).await?;
        if let Some(found) = find_walkie_started_matching(&tl_b.entries, &indoor_ev_a, 0) {
            break found;
        }
        if Instant::now() >= truck_deadline {
            bail!(
                "Phase B: timed out waiting for client_b InTruck WalkieStarted for {indoor_ev_a}"
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    println!(
        "[verify-walkie-static] Phase B client_b InTruck WalkieStarted: {indoor_ev_a} => {truck_sub_b:?}"
    );
    ensure!(
        !truck_sub_b.trim().is_empty() && !has_static_redaction(&truck_sub_b),
        "expected client_b InTruck walkie subtitle for {indoor_ev_a} to be crystal clear, got {truck_sub_b:?}"
    );

    let intruck_png = artifacts_dir.join("intruck_clear.png");
    let _ = client_b.screenshot(&intruck_png).await?;
    let intruck_ogg = artifacts_dir.join("intruck_clear.ogg");
    let intruck_spec = artifacts_dir.join("intruck_clear_spec.png");
    let intruck_snap = client_b
        .audio_snap(&AudioSnapRequest {
            seconds: 3.0,
            ogg_path: intruck_ogg.to_string_lossy().into_owned(),
            spectrogram_path: Some(intruck_spec.to_string_lossy().into_owned()),
            wav_path: None,
        })
        .await?;

    // Wait for indoor walkie line to finish cleanly before checking zzt bursts & tearing down.
    let indoor_end_deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let tl = client_a.timeline(Some(0)).await?;
        if find_walkie_ended_after(&tl.entries, &indoor_ev_a, indoor_seq_a).is_some() {
            break;
        }
        if Instant::now() >= indoor_end_deadline {
            bail!("Phase B: timed out waiting for indoor WalkieEnded for {indoor_ev_a}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let high_zzt_bursts = {
        let tl = client_a.timeline(Some(0)).await?;
        count_flat_audio_zzt_bursts(&tl.entries, 0)
    };
    println!("[verify-walkie-static] Phase B indoors flat_audio zzt bursts={high_zzt_bursts}");
    ensure!(
        high_zzt_bursts >= 3,
        "expected >= 3 radio-*-zzt bursts (intro + static overlay + outro), got {high_zzt_bursts}"
    );

    cluster.assert_all_logs_clean()?;

    let summary = json!({
        "spec": "03_part2_walkie_hunt_static",
        "phase_a_calm": {
            "event": calm_event,
            "subtitle": calm_subtitle,
            "zzt_bursts": calm_zzt_bursts,
            "non_silent": calm_snap.non_silent,
            "peak_dbfs": calm_snap.peak_dbfs,
            "rms_dbfs": calm_snap.rms_dbfs,
        },
        "phase_b_indoors_vs_intruck": {
            "room": room_name,
            "event": indoor_ev_a,
            "client_a_indoors_subtitle": indoor_sub_a,
            "client_b_intruck_subtitle": truck_sub_b,
            "indoors_zzt_bursts": high_zzt_bursts,
            "indoors_non_silent": indoors_snap.non_silent,
            "indoors_peak_dbfs": indoors_snap.peak_dbfs,
            "indoors_rms_dbfs": indoors_snap.rms_dbfs,
            "intruck_non_silent": intruck_snap.non_silent,
            "intruck_peak_dbfs": intruck_snap.peak_dbfs,
            "intruck_rms_dbfs": intruck_snap.rms_dbfs,
        },
        "logs_clean": true,
    });
    std::fs::write(
        artifacts_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    println!("[verify-walkie-static] PASS!");
    Ok(())
}
