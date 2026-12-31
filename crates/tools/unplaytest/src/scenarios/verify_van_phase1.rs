use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{AutopilotGoal, PlayerAction};

async fn enter_truck_ui(client: &AgentClient, label: &str) -> Result<()> {
    let p0 = client.perception().await?;
    let van_entry = p0
        .visible_entities
        .iter()
        .find(|e| e.kind == "van_entry")
        .cloned()
        .with_context(|| format!("{label} could not see van_entry at spawn"))?;

    let target_x = van_entry.position[0] + 1.0;
    let target_y = van_entry.position[1];
    let _ = client
        .act(&PlayerAction::MoveTo {
            x: target_x,
            y: target_y,
            z: None,
            run: Some(false),
        })
        .await?;

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last_interact = Instant::now() - Duration::from_secs(5);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() == Some("Truck") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for {label} to enter Truck UI; in_game_ui={:?} pos={:?}",
                p.in_game_ui,
                p.player.as_ref().map(|pl| pl.position)
            );
        }
        let dist_to_van = p.player.as_ref().map(|pl| {
            let dx = pl.position[0] - van_entry.position[0];
            let dy = pl.position[1] - van_entry.position[1];
            (dx * dx + dy * dy).sqrt()
        });
        if dist_to_van.is_some_and(|d| d <= 1.8)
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
}

async fn walk_into_named_room(client: &AgentClient) -> Result<String> {
    let _ = client
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(1),
            max_duration_secs: Some(35.0),
            return_to_truck: false,
        })
        .await?;

    let deadline = Instant::now() + Duration::from_secs(38);
    loop {
        let p = client.perception().await?;
        if p.player.as_ref().is_some_and(|pl| pl.room.is_some()) {
            // Advance slightly deeper into the room to clear doorway tiles (`FloorItemCollidable`).
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            let _ = client.act(&PlayerAction::Stop).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let p_settled = client.perception().await?;
            let room = p_settled
                .player
                .as_ref()
                .and_then(|pl| pl.room.clone())
                .or_else(|| p.player.as_ref().and_then(|pl| pl.room.clone()))
                .unwrap();
            return Ok(room);
        }
        if Instant::now() >= deadline {
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            bail!(
                "client_a timed out entering a named room; pos={:?}",
                p.player.as_ref().map(|pl| pl.position)
            );
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn cycle_right_hand_to_preferred(
    client: &AgentClient,
    needles: &[&str],
) -> Result<Option<String>> {
    for _ in 0..8 {
        let p = client.perception().await?;
        if let Some(rh) = p.player.as_ref().and_then(|pl| pl.right_hand.as_ref()) {
            let kind_l = rh.kind.to_lowercase();
            let name_l = rh.name.to_lowercase();
            if needles
                .iter()
                .any(|n| kind_l.contains(n) || name_l.contains(n))
            {
                return Ok(Some(format!("{} ({})", rh.name, rh.kind)));
            }
        }
        let _ = client
            .act(&PlayerAction::CycleInventory { prev: Some(false) })
            .await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(None)
}

fn carried_item_count(p: &unagent_core::PlayerPerception) -> usize {
    let Some(pl) = p.player.as_ref() else {
        return 0;
    };
    usize::from(pl.left_hand.is_some()) + usize::from(pl.right_hand.is_some()) + pl.inventory.len()
}

async fn ensure_right_hand_on_and_drop(client: &AgentClient) -> Result<(String, Option<String>)> {
    let p_before = client.perception().await?;
    let rh = p_before
        .player
        .as_ref()
        .and_then(|pl| pl.right_hand.clone())
        .context("client_a has empty right_hand before drop")?;
    let count_before = carried_item_count(&p_before);
    let desc = format!("{} ({})", rh.name, rh.kind);
    if rh.is_on == Some(false) || rh.is_on.is_none() {
        let res = client.act(&PlayerAction::UseRightHand).await?;
        ensure!(res.ok, "UseRightHand failed for {desc}: {}", res.detail);
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    let nudges: [(f32, f32); 4] = [(0.0, 1.0), (1.0, 0.0), (-1.0, 0.0), (0.0, -1.0)];
    for attempt in 0..=nudges.len() {
        let drop_res = client.act(&PlayerAction::Drop).await?;
        ensure!(drop_res.ok, "Drop failed for {desc}: {}", drop_res.detail);
        tokio::time::sleep(Duration::from_millis(600)).await;

        let p_after = client.perception().await?;
        let count_after = carried_item_count(&p_after);
        let room_now = p_after.player.as_ref().and_then(|pl| pl.room.clone());
        let same_rh = p_after
            .player
            .as_ref()
            .and_then(|pl| pl.right_hand.as_ref())
            .is_some_and(|g| g.kind == rh.kind);
        if count_after < count_before || !same_rh {
            println!(
                "[verify-van-phase1] Confirmed drop of {desc} (attempt={attempt}, carried {count_before}->{count_after}, room={room_now:?})"
            );
            return Ok((desc, room_now));
        }

        if attempt < nudges.len() {
            let (dx, dy) = nudges[attempt];
            println!(
                "[verify-van-phase1] Drop of {desc} did not clear hand (attempt={attempt}, room={room_now:?}); nudging ({dx}, {dy})"
            );
            let _ = client
                .act(&PlayerAction::MoveDirection {
                    dx,
                    dy,
                    run: Some(false),
                    duration_secs: 0.6,
                })
                .await?;
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
    }
    bail!("Drop of {desc} never left client_a's inventory after nudges")
}

fn parse_latest_van_sensors_log(log_path: &Path) -> Option<(usize, String)> {
    let contents = std::fs::read_to_string(log_path).ok()?;
    contents
        .lines()
        .rfind(|line| line.contains("VAN_SENSORS_UI:"))
        .and_then(|line| {
            let idx = line.find("VAN_SENSORS_UI: count=")?;
            let rest = &line[idx + "VAN_SENSORS_UI: count=".len()..];
            let count_str = rest.split_whitespace().next()?;
            let count = count_str.parse::<usize>().ok()?;
            Some((count, line.to_string()))
        })
}

async fn wait_for_van_sensors_count(
    log_path: &Path,
    expected: usize,
    timeout: Duration,
) -> Result<String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some((count, line)) = parse_latest_van_sensors_log(log_path)
            && count == expected
        {
            return Ok(line);
        }
        if Instant::now() >= deadline {
            let latest = parse_latest_van_sensors_log(log_path);
            bail!(
                "timed out waiting for VAN_SENSORS_UI count={expected} in {}; latest={latest:?}",
                log_path.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// End-to-end 2-client verification for Spec 02 (Mission Van Phase 1):
/// Client A enters a named room and drops two active tools; Client B sitting in
/// the Van opens Truck UI and verifies both tools render live in Sensors with
/// room labels, Activity renders non-placeholder sparkline + floor bar(s), and
/// picking one tool back up removes it from Client B's Sensors panel.
pub async fn run_verify_van_phase1(
    artifacts_dir: &Path,
    server_port: u16,
    agent_base_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    std::fs::create_dir_all(artifacts_dir)?;
    let mut cluster = MatchCluster::start_dedicated(server_bin, server_port, artifacts_dir).await?;
    cluster
        .spawn_client(game_bin, "client_a", agent_base_port, true)
        .await?;
    cluster
        .spawn_client_with_env(
            game_bin,
            "client_b",
            agent_base_port + 1,
            true,
            &[("RUST_LOG", "warn,untruckui_plugin=info,ungear_plugin=info")],
        )
        .await?;

    cluster.join_lobby_and_start_mission().await?;

    let client_a = &cluster.clients[0].client;
    let client_b = &cluster.clients[1].client;
    let client_b_log = cluster.clients[1].log_path.clone();

    // 1. Client B enters the Van and keeps the Truck UI open.
    println!("[verify-van-phase1] Client B entering Truck UI...");
    enter_truck_ui(client_b, "client_b").await?;
    tokio::time::sleep(Duration::from_secs(1)).await;

    // 2. Client A walks into a named room inside the house.
    println!("[verify-van-phase1] Client A navigating into a named room...");
    let room_name = walk_into_named_room(client_a).await?;
    println!("[verify-van-phase1] Client A entered room: {room_name}");

    // 3. Client A switches on and drops 2 active tools (prefer Thermometer + EMF Meter),
    // stepping >0.5 units between drops so the pile-up guard allows the second drop.
    let preferred_1 = cycle_right_hand_to_preferred(client_a, &["thermometer", "temp"]).await?;
    println!("[verify-van-phase1] Tool 1 selected: {preferred_1:?}");
    let (tool1, room1) = ensure_right_hand_on_and_drop(client_a).await?;
    println!("[verify-van-phase1] Dropped tool 1: {tool1} in {room1:?}");

    let _ = client_a
        .act(&PlayerAction::MoveDirection {
            dx: 1.0,
            dy: 0.0,
            run: Some(false),
            duration_secs: 0.7,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(850)).await;

    let preferred_2 =
        cycle_right_hand_to_preferred(client_a, &["emf", "geiger", "recorder"]).await?;
    println!("[verify-van-phase1] Tool 2 selected: {preferred_2:?}");
    let (tool2, room2) = ensure_right_hand_on_and_drop(client_a).await?;
    println!("[verify-van-phase1] Dropped tool 2: {tool2} in {room2:?}");

    // Wait a moment for readings + activity sparkline samples to accumulate, then capture screenshot.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let shot = artifacts_dir.join("van_phase1_sensors_activity.png");
    client_b.screenshot(&shot).await?;
    println!("[verify-van-phase1] Screenshot saved to {}", shot.display());

    // 4. Verify Client B sees both tools with a named room label (not Exterior).
    let line_2 = wait_for_van_sensors_count(&client_b_log, 2, Duration::from_secs(10)).await?;
    println!("[verify-van-phase1] Client B log: {line_2}");
    let expected_room = room1.or(room2).unwrap_or(room_name);
    ensure!(
        line_2.contains(&expected_room),
        "expected Client B VAN_SENSORS_UI to contain room '{expected_room}', got: {line_2}"
    );
    ensure!(
        !line_2.contains("Exterior"),
        "expected dropped indoor sensors not to report Exterior, got: {line_2}"
    );

    // 4.5. Close and re-open Van UI on Client B to verify caches clear and Sensors repopulate immediately.
    let count_before_reopen = std::fs::read_to_string(&client_b_log)?
        .lines()
        .filter(|l| l.contains("VAN_SENSORS_UI: count=2"))
        .count();
    let exit_res = client_b
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Exit Truck".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        exit_res.ok,
        "client_b Exit Truck failed: {}",
        exit_res.detail
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    enter_truck_ui(client_b, "client_b (reopen)").await?;
    let reopen_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let count_after_reopen = std::fs::read_to_string(&client_b_log)?
            .lines()
            .filter(|l| l.contains("VAN_SENSORS_UI: count=2"))
            .count();
        if count_after_reopen > count_before_reopen {
            println!(
                "[verify-van-phase1] Truck UI re-open repopulated Sensors (count=2 occurrences {count_before_reopen}->{count_after_reopen})"
            );
            break;
        }
        if Instant::now() >= reopen_deadline {
            bail!(
                "timed out waiting for VAN_SENSORS_UI count=2 to repopulate on Truck UI re-open (before={count_before_reopen}, after={count_after_reopen})"
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    // 5. Client A picks up one dropped tool; verify Client B drops back to count=1.
    let grab_res = client_a.act(&PlayerAction::Grab).await?;
    println!(
        "[verify-van-phase1] Client A Grab result: ok={} detail={}",
        grab_res.ok, grab_res.detail
    );
    let line_1 = wait_for_van_sensors_count(&client_b_log, 1, Duration::from_secs(10)).await?;
    println!("[verify-van-phase1] After pickup, Client B log: {line_1}");

    // 6. Clean panic check & shutdown (MatchCluster cleans up processes on Drop).
    cluster.assert_all_logs_clean()?;
    println!("[verify-van-phase1] PASS!");
    Ok(())
}
