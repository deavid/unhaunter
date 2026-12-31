use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use crate::process::{ManagedProcess, assert_no_panics};
use crate::scenarios::autopilot_run::format_timeline_line;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use unagent_core::{AutopilotGoal, PlayerAction};

/// Configuration for the `win-mission` autonomous full-mission playtest scenario.
pub struct WinMissionConfig {
    pub artifacts_dir: PathBuf,
    pub dedicated: bool,
    pub map: String,
    pub difficulty: Option<String>,
    pub server_port: u16,
    pub agent_port: u16,
    pub max_secs: f32,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
    pub full_graphics: bool,
}

enum ClusterHandle {
    Solo {
        _process: ManagedProcess,
        log_path: PathBuf,
    },
    Dedicated(MatchCluster),
}

impl ClusterHandle {
    fn assert_logs_clean(&self) -> Result<()> {
        match self {
            ClusterHandle::Solo { log_path, .. } => assert_no_panics(log_path),
            ClusterHandle::Dedicated(cluster) => cluster.assert_all_logs_clean(),
        }
    }
}

async fn wait_for_enabled_button(
    client: &AgentClient,
    substr: &str,
    timeout: Duration,
) -> Result<u64> {
    let needle = substr.to_lowercase();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains(&needle))
        {
            return Ok(btn.entity_bits);
        }
        if Instant::now() >= deadline {
            let btns: Vec<String> = client
                .perception()
                .await
                .map(|p| {
                    p.ui_buttons
                        .iter()
                        .map(|b| format!("{} (dis={})", b.label, b.disabled))
                        .collect()
                })
                .unwrap_or_default();
            bail!(
                "timed out waiting for enabled button containing '{}'; visible={:?}",
                substr,
                btns
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn click_enabled_button(client: &AgentClient, substr: &str, timeout: Duration) -> Result<()> {
    let bits = wait_for_enabled_button(client, substr, timeout).await?;
    let resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        resp.ok,
        "failed to click button matching '{}': {}",
        substr,
        resp.detail
    );
    Ok(())
}

async fn start_solo_mission(cfg: &WinMissionConfig) -> Result<(ClusterHandle, AgentClient)> {
    let log_path = cfg.artifacts_dir.join("solo_game.log");
    let repo_root = std::env::current_dir().context("failed to determine cwd")?;
    let asset_root = repo_root.to_string_lossy().into_owned();
    let agent_port_str = cfg.agent_port.to_string();
    let game_bin_str = cfg.game_bin.to_string_lossy().into_owned();

    let use_low_graphics =
        !cfg.full_graphics && std::env::var_os("UNPLAYTEST_FULL_GRAPHICS").is_none();
    let mut args = vec![
        "-a",
        "-s",
        "-screen 0 1280x800x24",
        &game_bin_str,
        "--free-agency-gear",
        "--mute",
    ];
    if use_low_graphics {
        args.push("--low-graphics");
    }
    args.extend(["--agent-port", &agent_port_str, "--agent-audio-capture"]);
    let envs = [
        ("RUST_LOG", "info"),
        ("BEVY_ASSET_ROOT", asset_root.as_str()),
    ];

    let process = ManagedProcess::spawn_with_options(
        "solo-win-mission",
        "xvfb-run",
        args,
        &log_path,
        Some(&repo_root),
        &envs,
    )?;

    let client = AgentClient::new(cfg.agent_port);
    client.wait_health(Duration::from_secs(45)).await?;
    client
        .wait_ui_context("MainMenu", Duration::from_secs(45))
        .await?;

    if let Some(ref diff) = cfg.difficulty {
        click_enabled_button(&client, "Custom Mission", Duration::from_secs(15)).await?;
        client
            .wait_ui_context("MapHub", Duration::from_secs(15))
            .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        click_enabled_button(&client, diff, Duration::from_secs(15)).await?;
    } else {
        click_enabled_button(&client, "Campaign", Duration::from_secs(15)).await?;
    }

    client
        .wait_ui_context("MissionSelect", Duration::from_secs(15))
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    click_enabled_button(&client, &cfg.map, Duration::from_secs(15)).await?;
    client.wait_in_game_ready(Duration::from_secs(60)).await?;

    Ok((
        ClusterHandle::Solo {
            _process: process,
            log_path,
        },
        client,
    ))
}

async fn start_dedicated_mission(cfg: &WinMissionConfig) -> Result<(ClusterHandle, AgentClient)> {
    let mut cluster =
        MatchCluster::start_dedicated(&cfg.server_bin, cfg.server_port, &cfg.artifacts_dir).await?;
    let idx = cluster
        .spawn_client(&cfg.game_bin, "client_a", cfg.agent_port, true)
        .await?;
    let client = cluster.clients[idx].client.clone();

    if let Some(ref diff) = cfg.difficulty {
        click_enabled_button(&client, "Multiplayer Lobby", Duration::from_secs(15)).await?;
        client
            .wait_ui_context("Lobby", Duration::from_secs(30))
            .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        click_enabled_button(&client, "Select Difficulty", Duration::from_secs(15)).await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        click_enabled_button(&client, diff, Duration::from_secs(15)).await?;
        tokio::time::sleep(Duration::from_millis(400)).await;

        cluster.select_map_and_start_mission(Some(&cfg.map)).await?;
        client.wait_in_game_ready(Duration::from_secs(60)).await?;
    } else {
        cluster.start_single_client_mission(Some(&cfg.map)).await?;
    }

    Ok((ClusterHandle::Dedicated(cluster), client))
}

/// Run the full autonomous investigation + expulsion + mission-win verification scenario.
pub async fn run_win_mission(cfg: WinMissionConfig) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir).with_context(|| {
        format!(
            "failed to create artifacts directory {}",
            cfg.artifacts_dir.display()
        )
    })?;

    let (cluster, client) = if cfg.dedicated {
        eprintln!(
            "[win-mission] Starting Dedicated mode (server_port={}, agent_port={}, map='{}', difficulty={:?})",
            cfg.server_port, cfg.agent_port, cfg.map, cfg.difficulty
        );
        start_dedicated_mission(&cfg).await?
    } else {
        eprintln!(
            "[win-mission] Starting Solo EmbeddedServer mode (agent_port={}, map='{}', difficulty={:?})",
            cfg.agent_port, cfg.map, cfg.difficulty
        );
        start_solo_mission(&cfg).await?
    };

    tokio::time::sleep(Duration::from_millis(1200)).await;

    let initial_status = client
        .set_autopilot(&AutopilotGoal::WinMission {
            max_duration_secs: cfg.max_secs,
        })
        .await?;
    eprintln!(
        "[win-mission] started goal={:?} phase={}",
        initial_status.goal, initial_status.phase
    );

    let deadline = Instant::now() + Duration::from_secs_f32(cfg.max_secs + 60.0);
    let mut captured_journal = false;
    let mut captured_expelled = false;
    let mut journal_shot = None;
    let mut expelled_shot = None;
    let mut blocker_detail: Option<String> = None;

    let final_status = loop {
        let status = client.get_autopilot().await?;
        let p = client.perception().await?;

        eprintln!(
            "[win-mission] phase={} ui={} rooms={} ev={:?} rem_ghosts={} deduced={:?} crafted={} expelled={} elapsed={:.1}s note={}",
            status.phase,
            p.ui_context,
            status.memory.visited_rooms.len(),
            status.memory.confirmed_evidences,
            status.memory.possible_ghosts_count,
            status.memory.deduced_ghost,
            status.memory.repellent_crafted,
            status.memory.ghost_expelled,
            status.elapsed_secs,
            status.last_note
        );

        if !captured_journal
            && status.phase == "craft_repellent"
            && p.in_game_ui.as_deref() == Some("Truck")
            && (status.memory.repellent_crafted
                || status.last_note.starts_with("holding Craft")
                || status.last_note.starts_with("blocker:"))
        {
            captured_journal = true;
            journal_shot = Some(
                client
                    .screenshot(&cfg.artifacts_dir.join("win_mission_journal.png"))
                    .await?,
            );
        }

        if !captured_expelled && status.memory.ghost_expelled {
            captured_expelled = true;
            expelled_shot = Some(
                client
                    .screenshot(&cfg.artifacts_dir.join("win_mission_expelled.png"))
                    .await?,
            );
        }

        if status.last_note.starts_with("blocker:") {
            blocker_detail = Some(format!(
                "{} | player_gear={:?}",
                status.last_note,
                p.player.as_ref().map(|pl| (
                    &pl.left_hand,
                    &pl.right_hand,
                    &pl.belt,
                    &pl.backpack,
                    &pl.inventory
                ))
            ));
            break status;
        }

        if status.completed || p.ui_context == "Summary" {
            break status;
        }

        if Instant::now() >= deadline {
            blocker_detail = Some(format!(
                "timed out after {:.1}s in phase='{}' (note='{}', ev={:?}, rem_ghosts={}, deduced={:?}, crafted={}, expelled={})",
                cfg.max_secs + 60.0,
                status.phase,
                status.last_note,
                status.memory.confirmed_evidences,
                status.memory.possible_ghosts_count,
                status.memory.deduced_ghost,
                status.memory.repellent_crafted,
                status.memory.ghost_expelled,
            ));
            break status;
        }

        tokio::time::sleep(Duration::from_millis(1500)).await;
    };

    // If Summary was reached, let summary UI populate for ~1.5s then capture screenshot.
    let mut final_perception = client.perception().await?;
    if final_perception.ui_context == "Summary" {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        final_perception = client.perception().await?;
    }

    let summary_shot = client
        .screenshot(&cfg.artifacts_dir.join("win_mission_summary.png"))
        .await?;

    let timeline = client.timeline(None).await?;
    let timeline_path = cfg.artifacts_dir.join("timeline.json");
    fs::write(&timeline_path, serde_json::to_string_pretty(&timeline)?)?;

    eprintln!(
        "=== Mission Timeline ({} entries, mission_secs={:.1}s) ===",
        timeline.entries.len(),
        timeline.mission_secs
    );
    for entry in &timeline.entries {
        eprintln!("{}", format_timeline_line(entry));
    }

    let logs_check = cluster.assert_logs_clean();
    let logs_clean = logs_check.is_ok();

    let summary = json!({
        "scenario": "win_mission",
        "dedicated": cfg.dedicated,
        "map": cfg.map,
        "difficulty": cfg.difficulty,
        "autopilot": final_status,
        "summary_perception": final_perception.summary,
        "ui_context": final_perception.ui_context,
        "blocker": blocker_detail,
        "screenshots": {
            "journal": journal_shot,
            "expelled": expelled_shot,
            "summary": summary_shot,
        },
        "timeline_entry_count": timeline.entries.len(),
        "timeline_path": timeline_path,
        "logs_clean": logs_clean,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);
    logs_check?;

    if let Some(blocker) = blocker_detail {
        bail!("win-mission blocked: {}", blocker);
    }

    ensure!(
        final_status.completed,
        "expected WinMission autopilot completed=true, got phase='{}' note='{}'",
        final_status.phase,
        final_status.last_note
    );
    ensure!(
        final_status.memory.deduced_ghost.is_some(),
        "expected deduced_ghost to be Some, got None (evidences={:?})",
        final_status.memory.confirmed_evidences
    );
    ensure!(
        final_status.memory.repellent_crafted,
        "expected repellent_crafted=true"
    );
    ensure!(
        final_status.memory.ghost_expelled,
        "expected ghost_expelled=true"
    );
    ensure!(
        final_perception.ui_context == "Summary",
        "expected final ui_context=='Summary', got '{}'",
        final_perception.ui_context
    );
    let summary_ok = final_perception
        .summary
        .as_ref()
        .and_then(|s| s.mission_successful);
    ensure!(
        summary_ok == Some(true),
        "expected summary.mission_successful == Some(true), got {:?}",
        final_perception.summary
    );

    Ok(())
}
