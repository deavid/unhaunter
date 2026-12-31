use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use anyhow::{Result, bail, ensure};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{AutopilotGoal, PlayerAction, TimelineEvent};

async fn open_nearest_door_via_explore(client: &AgentClient, label: &str) -> Result<()> {
    let _ = client
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(1),
            max_duration_secs: Some(30.0),
            return_to_truck: false,
        })
        .await?;
    let deadline = Instant::now() + Duration::from_secs(28);
    loop {
        let p = client.perception().await?;
        if p.player.as_ref().is_some_and(|pl| pl.room.is_some()) {
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            let _ = client.act(&PlayerAction::Stop).await;
            println!("[verify-door-slams] {label} entered house and opened doorway");
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            bail!("timed out waiting for {label} to enter house");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

fn count_log_token(path: &Path, token: &str) -> usize {
    std::fs::read_to_string(path)
        .map(|s| s.lines().filter(|l| l.contains(token)).count())
        .unwrap_or(0)
}

fn find_door_close_replicated_sfx(entries: &[unagent_core::TimelineEntry]) -> Option<u32> {
    entries.iter().find_map(|e| match &e.event {
        TimelineEvent::SfxBurst {
            source,
            sound_file,
            count,
            ..
        } if source == "replicated_sound" && sound_file.contains("door-close") => Some(*count),
        _ => None,
    })
}

fn parse_slam_timestamps_by_entity(server_log: &Path) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let Ok(text) = std::fs::read_to_string(server_log) else {
        return map;
    };
    for line in text.lines() {
        if !line.contains("MIASMA_DOOR_SLAM:") {
            continue;
        }
        if let Some(idx) = line.find("entity=") {
            let rest = &line[idx + "entity=".len()..];
            let entity_id = rest.split_whitespace().next().unwrap_or("unknown");
            let ts = line.split_whitespace().next().unwrap_or("").to_string();
            map.entry(entity_id.to_string()).or_default().push(ts);
        }
    }
    map
}

/// End-to-end 2-client verification for Spec 03 Part 1 (Miasma Velocity Door Slams):
/// 1. Calm phase: open doorway near spawn does NOT slam under ambient calm drift.
/// 2. High-agitation phase (`UNHAUNTER_TEST_FORCE_HIGH_AGITATION=1`): open doorway
///    authoritatively slams shut on server, broadcasts `sounds/door-close.ogg` via
///    `ReplicatedSoundEvent` to clients, and respects per-door cooldown (zero spam).
pub async fn run_verify_door_slams(
    artifacts_dir: &Path,
    server_port: u16,
    agent_base_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    // --- Phase A: Calm drift must NOT slam an open door ---
    let calm_dir = artifacts_dir.join("calm");
    std::fs::create_dir_all(&calm_dir)?;
    println!("[verify-door-slams] Phase A (calm): starting dedicated server on port {server_port}");
    {
        let mut cluster = MatchCluster::start_dedicated(server_bin, server_port, &calm_dir).await?;
        let server_log = cluster.server_log.clone();
        cluster
            .spawn_client(game_bin, "client_a", agent_base_port, true)
            .await?;
        cluster
            .spawn_client(game_bin, "client_b", agent_base_port + 1, true)
            .await?;
        cluster.join_lobby_and_start_mission().await?;

        let client_a = &cluster.clients[0].client;
        open_nearest_door_via_explore(client_a, "calm client_a").await?;
        tokio::time::sleep(Duration::from_secs(6)).await;

        let calm_slams = count_log_token(&server_log, "MIASMA_DOOR_SLAM:");
        println!("[verify-door-slams] Phase A (calm) MIASMA_DOOR_SLAM count={calm_slams}");
        ensure!(
            calm_slams == 0,
            "expected 0 door slams under calm ambient drift, got {calm_slams}"
        );
        cluster.assert_all_logs_clean()?;
    }

    // Brief pause for UDP port teardown before Phase B.
    tokio::time::sleep(Duration::from_millis(500)).await;

    // --- Phase B: High-agitation gust MUST slam aligned open door ---
    let agitated_dir = artifacts_dir.join("agitated");
    std::fs::create_dir_all(&agitated_dir)?;
    let ag_port = server_port + 1;
    println!(
        "[verify-door-slams] Phase B (high agitation): starting dedicated server on port {ag_port}"
    );
    let mut cluster = MatchCluster::start_dedicated_with_envs(
        server_bin,
        ag_port,
        &agitated_dir,
        &[("UNHAUNTER_TEST_FORCE_HIGH_AGITATION", "1")],
    )
    .await?;
    let server_log = cluster.server_log.clone();
    cluster
        .spawn_client(game_bin, "client_a", agent_base_port + 2, true)
        .await?;
    cluster
        .spawn_client(game_bin, "client_b", agent_base_port + 3, true)
        .await?;
    cluster.join_lobby_and_start_mission().await?;

    let client_a = &cluster.clients[0].client;
    let client_b = &cluster.clients[1].client;
    open_nearest_door_via_explore(client_a, "agitated client_a").await?;

    // Wait for server-authoritative MIASMA_DOOR_SLAM.
    let slam_deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let slams = count_log_token(&server_log, "MIASMA_DOOR_SLAM:");
        if slams > 0 {
            let line = std::fs::read_to_string(&server_log)?
                .lines()
                .find(|l| l.contains("MIASMA_DOOR_SLAM:"))
                .unwrap_or("")
                .to_string();
            println!("[verify-door-slams] Phase B server slam: {line}");
            break;
        }
        if Instant::now() >= slam_deadline {
            bail!(
                "timed out waiting for MIASMA_DOOR_SLAM under UNHAUNTER_TEST_FORCE_HIGH_AGITATION=1 in {}",
                server_log.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    // Observe 3s to confirm no rapid slam spam and replicated door-close SFX reaches clients.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let by_entity = parse_slam_timestamps_by_entity(&server_log);
    for (entity, times) in &by_entity {
        ensure!(
            times.len() <= 2,
            "door {entity} slammed {} times too rapidly: {times:?}",
            times.len()
        );
    }

    let tl_a = client_a.timeline(Some(0)).await?;
    let tl_b = client_b.timeline(Some(0)).await?;
    let sfx_a = find_door_close_replicated_sfx(&tl_a.entries);
    let sfx_b = find_door_close_replicated_sfx(&tl_b.entries);
    println!(
        "[verify-door-slams] Replicated door-close SFX: client_a={sfx_a:?} client_b={sfx_b:?}"
    );
    ensure!(
        sfx_a.is_some() || sfx_b.is_some(),
        "expected at least one client to receive replicated door-close SFX"
    );

    cluster.assert_all_logs_clean()?;
    println!("[verify-door-slams] PASS!");
    Ok(())
}
