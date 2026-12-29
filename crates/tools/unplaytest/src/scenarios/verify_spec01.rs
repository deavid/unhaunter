use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use crate::scenarios::repro_b09::is_ghost_button_label;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use unagent_core::{GearPerception, PlayerAction, PlayerPerception, TimelineEvent, UiButtonInfo};

/// Configuration for the `verify-spec01` end-to-end scenario.
pub struct VerifySpec01Config {
    pub artifacts_dir: PathBuf,
    pub server_port: u16,
    pub agent_port: u16,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
}

async fn select_difficulty_and_start_mission(
    cluster: &MatchCluster,
    client: &AgentClient,
    difficulty_label: &str,
    map_filter: &str,
) -> Result<()> {
    let lobby_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Multiplayer Lobby".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        lobby_resp.ok,
        "failed to click Multiplayer Lobby: {}",
        lobby_resp.detail
    );
    client
        .wait_ui_context("Lobby", Duration::from_secs(30))
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let select_diff_deadline = Instant::now() + Duration::from_secs(15);
    let select_diff_btn = loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains("select difficulty"))
        {
            break btn.clone();
        }
        if Instant::now() >= select_diff_deadline {
            bail!(
                "timed out waiting for 'Select Difficulty' button in Lobby; buttons={:?}",
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let open_diff_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(select_diff_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        open_diff_resp.ok,
        "failed to click Select Difficulty: {}",
        open_diff_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(400)).await;

    let diff_needle = difficulty_label.to_lowercase();
    let diff_deadline = Instant::now() + Duration::from_secs(10);
    let diff_btn = loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains(&diff_needle))
        {
            break btn.clone();
        }
        if Instant::now() >= diff_deadline {
            bail!(
                "timed out waiting for difficulty choice '{}'; buttons={:?}",
                difficulty_label,
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let pick_diff_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(diff_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        pick_diff_resp.ok,
        "failed to select difficulty '{}': {}",
        diff_btn.label,
        pick_diff_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(400)).await;

    cluster
        .select_map_and_start_mission(Some(map_filter))
        .await?;
    client.wait_in_game_ready(Duration::from_secs(60)).await?;
    Ok(())
}

async fn enter_truck(client: &AgentClient) -> Result<()> {
    let p_cur = client.perception().await?;
    if p_cur.in_game_ui.as_deref() == Some("Truck") {
        return Ok(());
    }

    let van_entry = p_cur
        .visible_entities
        .iter()
        .find(|e| e.kind == "van_entry")
        .cloned()
        .context("client could not see van_entry")?;

    let dist_at_start = p_cur.player.as_ref().map(|pl| {
        let dx = pl.position[0] - van_entry.position[0];
        let dy = pl.position[1] - van_entry.position[1];
        (dx * dx + dy * dy).sqrt()
    });

    if dist_at_start.is_none_or(|d| d > 1.5) {
        let _ = client
            .act(&PlayerAction::MoveTo {
                x: van_entry.position[0] + 1.0,
                y: van_entry.position[1],
                z: None,
                run: Some(false),
            })
            .await?;
    }

    let deadline = Instant::now() + Duration::from_secs(15);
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
                "timed out waiting to enter Truck UI; in_game_ui={:?} pos={:?}",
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

async fn exit_truck(client: &AgentClient) -> Result<()> {
    let p = client.perception().await?;
    if p.in_game_ui.as_deref() != Some("Truck") {
        return Ok(());
    }
    let resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Exit Truck".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(resp.ok, "failed to click Exit Truck: {}", resp.detail);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() != Some("Truck") {
            tokio::time::sleep(Duration::from_millis(400)).await;
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting to exit Truck UI");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn count_enabled_ghost_buttons(p: &PlayerPerception) -> Vec<String> {
    p.ui_buttons
        .iter()
        .filter(|b| b.kind == "truck_button" && !b.disabled && is_ghost_button_label(&b.label))
        .map(|b| b.label.clone())
        .collect()
}

fn find_right_hand(p: &PlayerPerception) -> Option<&GearPerception> {
    p.player.as_ref()?.right_hand.as_ref()
}

async fn equip_emf_and_thermometer_in_truck(client: &AgentClient) -> Result<()> {
    enter_truck(client).await?;

    let p = client.perception().await?;
    let has_loadout_buttons = p.ui_buttons.iter().any(|b| b.kind == "loadout_button");
    if !has_loadout_buttons {
        let resp = client
            .act(&PlayerAction::ClickButton {
                entity_bits: None,
                label: Some("Loadout".to_string()),
                hold_secs: None,
            })
            .await?;
        ensure!(resp.ok, "failed to click Loadout tab: {}", resp.detail);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    for gear_label in ["van_loadout:EMFMeter", "van_loadout:Thermometer"] {
        let resp = client
            .act(&PlayerAction::ClickButton {
                entity_bits: None,
                label: Some(gear_label.to_string()),
                hold_secs: None,
            })
            .await?;
        ensure!(
            resp.ok,
            "failed to click loadout button '{}': {}",
            gear_label,
            resp.detail
        );
        tokio::time::sleep(Duration::from_millis(450)).await;
    }

    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let p = client.perception().await?;
        let has_emf = p.player.as_ref().is_some_and(|pl| {
            pl.right_hand.as_ref().is_some_and(|g| g.kind == "EMFMeter")
                || pl.left_hand.as_ref().is_some_and(|g| g.kind == "EMFMeter")
                || pl.inventory.iter().any(|g| g.kind == "EMFMeter")
        });
        let has_therm = p.player.as_ref().is_some_and(|pl| {
            pl.right_hand
                .as_ref()
                .is_some_and(|g| g.kind == "Thermometer")
                || pl
                    .left_hand
                    .as_ref()
                    .is_some_and(|g| g.kind == "Thermometer")
                || pl.inventory.iter().any(|g| g.kind == "Thermometer")
        });
        if has_emf && has_therm {
            break;
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for EMFMeter & Thermometer replication after loadout clicks; player={:?}",
                p.player
                    .as_ref()
                    .map(|pl| (&pl.left_hand, &pl.right_hand, &pl.inventory))
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    exit_truck(client).await?;
    Ok(())
}

async fn move_kind_to_right_hand(
    client: &AgentClient,
    target_kind: &str,
) -> Result<GearPerception> {
    for _ in 0..8 {
        let p = client.perception().await?;
        if let Some(rh) = find_right_hand(&p)
            && rh.kind == target_kind
        {
            return Ok(rh.clone());
        }
        if p.player
            .as_ref()
            .and_then(|pl| pl.left_hand.as_ref())
            .is_some_and(|lh| lh.kind == target_kind)
        {
            let resp = client.act(&PlayerAction::SwapHands).await?;
            ensure!(resp.ok, "SwapHands failed: {}", resp.detail);
        } else {
            let resp = client
                .act(&PlayerAction::CycleInventory { prev: Some(false) })
                .await?;
            ensure!(resp.ok, "CycleInventory failed: {}", resp.detail);
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
    let p = client.perception().await?;
    bail!(
        "failed to equip '{}' in right_hand; left={:?}, right={:?}, inv={:?}",
        target_kind,
        p.player.as_ref().and_then(|pl| pl.left_hand.as_ref()),
        p.player.as_ref().and_then(|pl| pl.right_hand.as_ref()),
        p.player.as_ref().map(|pl| &pl.inventory)
    );
}

async fn click_journal_button(client: &AgentClient, label: &str) -> Result<UiButtonInfo> {
    let p = client.perception().await?;
    let btn = p
        .ui_buttons
        .iter()
        .find(|b| {
            b.kind == "truck_button"
                && !b.disabled
                && b.label.to_lowercase().contains(&label.to_lowercase())
        })
        .cloned()
        .with_context(|| format!("enabled truck_button '{}' not found", label))?;

    let resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(resp.ok, "failed to click '{}': {}", btn.label, resp.detail);
    Ok(btn)
}

/// Run the Spec 01 end-to-end verification scenario.
pub async fn run_verify_spec01(cfg: VerifySpec01Config) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir).with_context(|| {
        format!(
            "failed to create artifacts directory {}",
            cfg.artifacts_dir.display()
        )
    })?;

    let mut cluster =
        MatchCluster::start_dedicated(&cfg.server_bin, cfg.server_port, &cfg.artifacts_dir).await?;
    let client_idx = cluster
        .spawn_client(&cfg.game_bin, "client_a", cfg.agent_port, true)
        .await?;
    let client = cluster.clients[client_idx].client.clone();

    // 1-2. Connect, select Standard Challenge (44 ghosts, all 8 evidences), start Whispering Shed, settle 2s.
    select_difficulty_and_start_mission(&cluster, &client, "Standard Challenge", "whispering shed")
        .await?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    // 3. Equip EMFMeter + Thermometer from Truck Loadout, then test active gear readouts outside Truck.
    equip_emf_and_thermometer_in_truck(&client).await?;

    let emf_initial = move_kind_to_right_hand(&client, "EMFMeter").await?;
    if emf_initial.is_on != Some(true) {
        let resp = client.act(&PlayerAction::UseRightHand).await?;
        ensure!(resp.ok, "UseRightHand failed for EMFMeter: {}", resp.detail);
    }

    // Wait 2.0s so EMFMeter finishes its 1.5s CALIBRATING... startup.
    tokio::time::sleep(Duration::from_secs(2)).await;

    let p_emf = client.perception().await?;
    let emf_after = find_right_hand(&p_emf)
        .cloned()
        .context("EMFMeter missing from right_hand after toggle")?;
    ensure!(
        emf_after.kind == "EMFMeter" && emf_after.is_on == Some(true),
        "expected EMFMeter to be ON, got {:?}",
        emf_after
    );
    let emf_status = emf_after
        .status_text
        .as_deref()
        .context("EMFMeter status_text missing")?;
    ensure!(
        !emf_status.contains("CALIBRATING"),
        "expected EMFMeter to finish calibrating after 2.0s, got {:?}",
        emf_status
    );
    ensure!(
        emf_status.contains("Reading:"),
        "expected EMFMeter active reading in status_text, got {:?}",
        emf_status
    );

    let near_char_png = cfg.artifacts_dir.join("near_char_readout.png");
    let near_char_shot = client.screenshot(&near_char_png).await?;

    // Turn EMFMeter off and switch to Thermometer to verify zero bogus toggle-on gradient chirp.
    let _ = client.act(&PlayerAction::UseRightHand).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let therm_initial = move_kind_to_right_hand(&client, "Thermometer").await?;
    if therm_initial.is_on == Some(true) {
        let _ = client.act(&PlayerAction::UseRightHand).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    let seq_before_therm = client.timeline(None).await?.next_seq;
    let therm_toggle_resp = client.act(&PlayerAction::UseRightHand).await?;
    ensure!(
        therm_toggle_resp.ok,
        "UseRightHand failed for Thermometer: {}",
        therm_toggle_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let p_therm = client.perception().await?;
    let therm_after = find_right_hand(&p_therm)
        .cloned()
        .context("Thermometer missing from right_hand after toggle")?;
    ensure!(
        therm_after.kind == "Thermometer" && therm_after.is_on == Some(true),
        "expected Thermometer to be ON, got {:?}",
        therm_after
    );
    let therm_status = therm_after
        .status_text
        .as_deref()
        .context("Thermometer status_text missing")?;
    ensure!(
        therm_status.contains("Temperature:"),
        "expected Thermometer status_text to contain 'Temperature:', got {:?}",
        therm_status
    );

    let therm_timeline = client.timeline(Some(seq_before_therm)).await?;
    let bogus_therm_chirps: Vec<_> = therm_timeline
        .entries
        .iter()
        .filter_map(|e| match &e.event {
            TimelineEvent::SfxBurst {
                source, sound_file, ..
            } if sound_file.contains("effects-chirp-short-a.ogg")
                || sound_file.contains("effects-chirp-short-d.ogg") =>
            {
                Some(format!("{}:{}", source, sound_file))
            }
            _ => None,
        })
        .collect();
    ensure!(
        bogus_therm_chirps.is_empty(),
        "Thermometer emitted bogus gradient chirp on toggle-on: {:?}",
        bogus_therm_chirps
    );

    // 4. Open Truck UI -> Journal tab.
    enter_truck(&client).await?;
    let journal_tab_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Journal".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        journal_tab_resp.ok,
        "failed to click Journal tab: {}",
        journal_tab_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    let p_journal_initial = client.perception().await?;
    let initial_candidates = count_enabled_ghost_buttons(&p_journal_initial);
    ensure!(
        initial_candidates.len() == 44,
        "expected 44 initial ghost candidates on Standard Challenge, got {} ({:?})",
        initial_candidates.len(),
        initial_candidates
    );

    let journal_initial_png = cfg.artifacts_dir.join("journal_initial.png");
    let journal_initial_shot = client.screenshot(&journal_initial_png).await?;

    // Narrow candidates by selecting 4 Bean Sidhe evidences (Freezing Temps, Floating Orbs, UV Ectoplasm, EMF Level 5).
    // On Standard Challenge (44 ghosts), those 4 narrow down to 3 candidates: Bean Sidhe, Hobs Tally, Maresca.
    let seq_before_journal = client.timeline(None).await?.next_seq;
    for ev_label in [
        "Freezing Temps",
        "Floating Orbs",
        "UV Ectoplasm",
        "EMF Level 5",
    ] {
        click_journal_button(&client, ev_label).await?;
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let p_journal_narrowed = client.perception().await?;
    let narrowed_candidates = count_enabled_ghost_buttons(&p_journal_narrowed);
    ensure!(
        narrowed_candidates.len() < initial_candidates.len() && !narrowed_candidates.is_empty(),
        "expected narrowed ghost candidates < {}, got {} ({:?})",
        initial_candidates.len(),
        narrowed_candidates.len(),
        narrowed_candidates
    );

    let journal_narrowed_png = cfg.artifacts_dir.join("journal_narrowed.png");
    let journal_narrowed_shot = client.screenshot(&journal_narrowed_png).await?;

    // Lock formula to 1 candidate (Bean Sidhe) via 5th evidence ("EVP Recording").
    click_journal_button(&client, "EVP Recording").await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let p_journal_locked = client.perception().await?;
    let locked_candidates = count_enabled_ghost_buttons(&p_journal_locked);
    ensure!(
        locked_candidates.len() == 1,
        "expected 1 locked candidate after 5 evidences, got {} ({:?})",
        locked_candidates.len(),
        locked_candidates
    );
    let journal_locked_png = cfg.artifacts_dir.join("journal_locked.png");
    let journal_locked_shot = client.screenshot(&journal_locked_png).await?;

    let journal_timeline = client.timeline(Some(seq_before_journal)).await?;
    let journal_changes: Vec<_> = journal_timeline
        .entries
        .iter()
        .filter(|e| matches!(e.event, TimelineEvent::JournalChanged { .. }))
        .collect();

    let logs_check = cluster.assert_all_logs_clean();
    let logs_clean = logs_check.is_ok();

    let summary = json!({
        "spec": "spec01_verify",
        "difficulty": "Standard Challenge",
        "emf_status_after_calibration": emf_after.status_text,
        "thermometer_status_after_toggle": therm_after.status_text,
        "bogus_thermometer_chirps_on_toggle": bogus_therm_chirps,
        "initial_ghost_candidates": initial_candidates.len(),
        "narrowed_ghost_candidates": narrowed_candidates,
        "locked_ghost_candidates": locked_candidates,
        "journal_changed_events": journal_changes.len(),
        "logs_clean": logs_clean,
        "artifacts": {
            "near_char_readout_png": near_char_shot,
            "journal_initial_png": journal_initial_shot,
            "journal_narrowed_png": journal_narrowed_shot,
            "journal_locked_png": journal_locked_shot,
            "server_log": cluster.server_log,
        },
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);
    logs_check?;

    Ok(())
}
