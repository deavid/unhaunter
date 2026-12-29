use crate::client::AgentClient;
use crate::process::ManagedProcess;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::PlayerAction;

/// End-to-end verification for Two-World Solo `EmbeddedServer` (`MemorySocket`):
/// 1. Launches a single Solo `unhaunter_game` process (no dedicated server, no `--join`).
/// 2. Enters a Solo Campaign mission (`The Whispering Shed`) through `EmbeddedServer`.
/// 3. Asserts replicated player/mission state via `/perception` and `/timeline`.
/// 4. Pauses for 17 real seconds (>15s Netcode keepalive timeout) and unpauses,
///    asserting the `MemorySocket` connection stays alive and responsive.
/// 5. Quits the mission (`Escape` -> `Q`) and immediately restarts Mission 2 (<2s),
///    asserting clean teardown and reload (Watchpoint #6).
pub async fn run_verify_solo_unification(
    artifacts_dir: &Path,
    agent_port: u16,
    game_bin: &Path,
) -> Result<()> {
    fs::create_dir_all(artifacts_dir)
        .with_context(|| format!("failed to create artifacts dir {}", artifacts_dir.display()))?;

    let log_path = artifacts_dir.join("solo_game.log");
    let repo_root = std::env::current_dir().context("failed to determine cwd")?;
    let asset_root = repo_root.to_string_lossy().into_owned();
    let agent_port_str = agent_port.to_string();
    let game_bin_str = game_bin.to_string_lossy().into_owned();

    let args = vec![
        "-a",
        "-s",
        "-screen 0 1280x800x24",
        &game_bin_str,
        "--mute",
        "--agent-port",
        &agent_port_str,
        "--agent-audio-capture",
    ];
    let envs = [
        ("RUST_LOG", "info"),
        ("BEVY_ASSET_ROOT", asset_root.as_str()),
    ];

    println!(
        "[verify-solo-unification] Launching single Solo unhaunter_game on agent_port={agent_port}"
    );
    let _proc = ManagedProcess::spawn_with_options(
        "solo-unhaunter",
        "xvfb-run",
        args,
        &log_path,
        Some(&repo_root),
        &envs,
    )?;

    let client = AgentClient::new(agent_port);
    client.wait_health(Duration::from_secs(30)).await?;

    // 1. Wait for MainMenu with "Campaign" button (proves Solo EmbeddedServer UX).
    let campaign_label = wait_for_button(&client, "Campaign", Duration::from_secs(20)).await?;
    client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some(campaign_label),
            hold_secs: None,
        })
        .await?;

    // 2. Select "The Whispering Shed" to launch Mission 1 via EmbeddedServer.
    let shed_label =
        wait_for_button(&client, "The Whispering Shed", Duration::from_secs(20)).await?;
    client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some(shed_label.clone()),
            hold_secs: None,
        })
        .await?;

    wait_for_ingame(&client, Duration::from_secs(45)).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    let p1 = client.perception().await?;
    if p1.player.is_none() || p1.ui_context != "InGame" {
        bail!(
            "Mission 1 did not stay InGame with player: ui_context={} player={:?}",
            p1.ui_context,
            p1.player
        );
    }
    let shot1 = artifacts_dir.join("solo_unification_ingame.png");
    client.screenshot(&shot1).await?;
    println!(
        "[verify-solo-unification] Mission 1 live! Screenshot saved to {}",
        shot1.display()
    );

    // 3. Watchpoint #1: Pause for 17 real seconds (>15s Netcode keepalive timeout).
    println!(
        "[verify-solo-unification] Pausing for 17 real seconds to verify Netcode keepalive..."
    );
    client
        .act(&PlayerAction::PressKey {
            key: "Escape".to_string(),
        })
        .await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let p_paused = client.perception().await?;
    if !p_paused.paused {
        bail!(
            "Expected perception.paused == true after Escape in Solo mode (in_game_ui={:?})",
            p_paused.in_game_ui
        );
    }
    let t_pause_start = client.timeline(Some(0)).await?.mission_secs;
    tokio::time::sleep(Duration::from_secs(16)).await;
    let t_pause_end = client.timeline(Some(0)).await?.mission_secs;
    let pause_virtual_delta = t_pause_end - t_pause_start;
    if pause_virtual_delta >= 0.25 {
        bail!(
            "Expected virtual mission_secs to stay frozen during 16s Solo pause: start={:.3}s end={:.3}s delta={:.3}s",
            t_pause_start,
            t_pause_end,
            pause_virtual_delta
        );
    }
    println!(
        "[verify-solo-unification] Solo pause froze Time<Virtual>: paused=true mission_secs {:.3}s -> {:.3}s (delta={:.3}s over 16s real)",
        t_pause_start, t_pause_end, pause_virtual_delta
    );

    // Unpause and verify we are still connected and responsive.
    client
        .act(&PlayerAction::PressKey {
            key: "Escape".to_string(),
        })
        .await?;
    tokio::time::sleep(Duration::from_secs(1)).await;

    let p_after_pause = client.perception().await?;
    if p_after_pause.ui_context != "InGame" || p_after_pause.player.is_none() {
        bail!(
            "Connection dropped or left InGame after 17s pause! ui_context={} in_game_ui={:?} player={:?}",
            p_after_pause.ui_context,
            p_after_pause.in_game_ui,
            p_after_pause.player
        );
    }
    if p_after_pause.paused {
        bail!(
            "Expected perception.paused == false after unpausing in Solo mode (in_game_ui={:?})",
            p_after_pause.in_game_ui
        );
    }
    client
        .act(&PlayerAction::MoveDirection {
            dx: 1.0,
            dy: 0.2,
            run: Some(false),
            duration_secs: 0.8,
        })
        .await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    println!("[verify-solo-unification] Survived 17s pause keepalive check!");

    // 4. Watchpoint #6: Quit mission (Escape -> Q) and immediately launch Mission 2 (<2s).
    println!("[verify-solo-unification] Quitting Mission 1 and restarting Mission 2...");
    client
        .act(&PlayerAction::PressKey {
            key: "Escape".to_string(),
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    client
        .act(&PlayerAction::PressKey {
            key: "KeyQ".to_string(),
        })
        .await?;

    let shed_label_2 =
        wait_for_button(&client, "The Whispering Shed", Duration::from_secs(20)).await?;
    let restart_start = Instant::now();
    client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some(shed_label_2),
            hold_secs: None,
        })
        .await?;
    let click_elapsed = restart_start.elapsed();
    println!(
        "[verify-solo-unification] Requested Mission 2 {:.2}s after returning to MissionSelect",
        click_elapsed.as_secs_f32()
    );

    wait_for_ingame(&client, Duration::from_secs(45)).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    let p2 = client.perception().await?;
    if p2.player.is_none() || p2.ui_context != "InGame" {
        bail!(
            "Mission 2 did not load cleanly: ui_context={} player={:?}",
            p2.ui_context,
            p2.player
        );
    }
    let shot2 = artifacts_dir.join("solo_unification_mission2.png");
    client.screenshot(&shot2).await?;
    println!(
        "[verify-solo-unification] Mission 2 live! Screenshot saved to {}",
        shot2.display()
    );

    // Dump timeline artifact
    if let Ok(timeline) = client.timeline(Some(0)).await {
        let tl_path = artifacts_dir.join("timeline.json");
        let _ = fs::write(&tl_path, serde_json::to_string_pretty(&timeline)?);
        println!(
            "[verify-solo-unification] Saved {} timeline entries to {}",
            timeline.entries.len(),
            tl_path.display()
        );
    }

    // Verify log invariants
    drop(_proc);
    let log_text = fs::read_to_string(&log_path).unwrap_or_default();
    if log_text.contains("panicked at") {
        bail!("Detected panic in solo game log at {}", log_path.display());
    }
    if !log_text.contains("MemorySocketServer") {
        bail!(
            "Expected MemorySocketServer startup line in {}",
            log_path.display()
        );
    }
    if !log_text.contains("CONNECTED to server") {
        bail!(
            "Expected RenetClient CONNECTED to server line in {}",
            log_path.display()
        );
    }

    println!("[verify-solo-unification] PASS!");
    Ok(())
}

async fn wait_for_button(client: &AgentClient, substr: &str, timeout: Duration) -> Result<String> {
    let needle = substr.to_lowercase();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| b.label.to_lowercase().contains(&needle))
        {
            return Ok(btn.label.clone());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for button containing '{substr}'");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn wait_for_ingame(client: &AgentClient, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && p.ui_context == "InGame"
            && p.player.is_some()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let last = client.perception().await.ok();
            bail!("timed out waiting for InGame with player; last={last:?}");
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}
