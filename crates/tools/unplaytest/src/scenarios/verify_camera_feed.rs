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
            tokio::time::sleep(Duration::from_millis(350)).await;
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

async fn exit_truck_to_map(client: &AgentClient, label: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() == Some("Running")
            && p.player.as_ref().is_some_and(|pl| !pl.in_truck)
        {
            return Ok(());
        }
        if let Some(btn) = p.ui_buttons.iter().find(|b| {
            let l = b.label.to_lowercase();
            !b.disabled && (l.contains("exit truck") || l.contains("exit van") || l == "close")
        }) {
            let _ = client
                .act(&PlayerAction::ClickButton {
                    entity_bits: Some(btn.entity_bits),
                    label: None,
                    hold_secs: None,
                })
                .await;
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for {label} to exit Truck UI; in_game_ui={:?}",
                p.in_game_ui
            );
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
}

async fn wait_for_button(client: &AgentClient, needle: &str, timeout: Duration) -> Result<u64> {
    let needle_l = needle.to_lowercase();
    let deadline = Instant::now() + timeout;
    loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase() == needle_l)
        {
            return Ok(btn.entity_bits);
        }
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains(&needle_l))
        {
            return Ok(btn.entity_bits);
        }
        if Instant::now() >= deadline {
            let avail: Vec<String> = p.ui_buttons.iter().map(|b| b.label.clone()).collect();
            bail!("timed out waiting for button '{needle}'; available={avail:?}");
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

fn find_videocam_belt_slot(p: &unagent_core::PlayerPerception) -> Option<u8> {
    let pl = p.player.as_ref()?;
    pl.belt
        .iter()
        .position(|s| s.as_ref().is_some_and(|g| g.kind == "Videocam"))
        .map(|i| i as u8)
}

fn find_videocam_bag_slot(p: &unagent_core::PlayerPerception) -> Option<u8> {
    let pl = p.player.as_ref()?;
    pl.backpack
        .iter()
        .position(|s| s.as_ref().is_some_and(|g| g.kind == "Videocam"))
        .map(|i| i as u8)
}

fn carried_item_count(p: &unagent_core::PlayerPerception) -> usize {
    let Some(pl) = p.player.as_ref() else {
        return 0;
    };
    let belt_count = pl.belt.iter().filter(|s| s.is_some()).count();
    let bag_count = pl.backpack.iter().filter(|s| s.is_some()).count();
    let overflow = usize::from(pl.overflow.is_some());
    if belt_count > 0 || bag_count > 0 || overflow > 0 {
        belt_count + bag_count + overflow
    } else {
        usize::from(pl.left_hand.is_some())
            + usize::from(pl.right_hand.is_some())
            + pl.inventory.len()
    }
}

async fn ensure_videocam_packed(client: &AgentClient) -> Result<()> {
    let p = client.perception().await?;
    if find_videocam_belt_slot(&p).is_some()
        || find_videocam_bag_slot(&p).is_some()
        || p.player
            .as_ref()
            .is_some_and(|pl| pl.overflow.as_ref().is_some_and(|g| g.kind == "Videocam"))
    {
        return Ok(());
    }

    let loadout_tab = wait_for_button(client, "loadout", Duration::from_secs(10)).await?;
    client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(loadout_tab),
            label: None,
            hold_secs: None,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(450)).await;

    let btn = wait_for_button(client, "van_loadout:Videocam", Duration::from_secs(10)).await?;
    let r = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(btn),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "failed clicking van_loadout:Videocam: {}", r.detail);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = client.perception().await?;
        let has_cam = find_videocam_belt_slot(&p).is_some()
            || find_videocam_bag_slot(&p).is_some()
            || p.player
                .as_ref()
                .is_some_and(|pl| pl.overflow.as_ref().is_some_and(|g| g.kind == "Videocam"));
        if has_cam {
            println!("[verify-camera-feed] Client A packed Videocam from Loadout");
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for packed Videocam to replicate on client_a");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn select_and_drop_videocam_off(client: &AgentClient) -> Result<Option<String>> {
    // If Videocam landed in backpack, swap it onto belt slot 0 first.
    let p0 = client.perception().await?;
    if find_videocam_belt_slot(&p0).is_none()
        && let Some(bag_slot) = find_videocam_bag_slot(&p0)
    {
        println!("[verify-camera-feed] Swapping Videocam from backpack[{bag_slot}] to belt[0]");
        let _ = client.act(&PlayerAction::ToggleBackpack).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = client
            .act(&PlayerAction::SwapBackpackBelt {
                bag_slot,
                belt_slot: 0,
            })
            .await?;
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let p = client.perception().await?;
            if p.player
                .as_ref()
                .is_some_and(|pl| pl.active_channel.is_none())
                && find_videocam_belt_slot(&p).is_some()
            {
                break;
            }
            if Instant::now() >= deadline {
                bail!("timed out waiting for Videocam swap from backpack to belt");
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let _ = client.act(&PlayerAction::CancelBackpack).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let p_ready = client.perception().await?;
    let slot = find_videocam_belt_slot(&p_ready)
        .context("client_a does not have Videocam on belt before drop")?;
    let _ = client.act(&PlayerAction::TapBeltSlot { slot }).await?;
    tokio::time::sleep(Duration::from_millis(350)).await;

    // Guarantee NV is OFF before deploying.
    let p_sel = client.perception().await?;
    let is_on = p_sel
        .player
        .as_ref()
        .and_then(|pl| pl.right_hand.as_ref())
        .and_then(|g| g.is_on)
        .or_else(|| {
            p_sel
                .player
                .as_ref()
                .and_then(|pl| pl.belt[slot as usize].as_ref())
                .and_then(|g| g.is_on)
        });
    if is_on == Some(true) {
        let r = client.act(&PlayerAction::UseRightHand).await?;
        ensure!(
            r.ok,
            "failed toggling Videocam OFF before drop: {}",
            r.detail
        );
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    // Aim slightly diagonally so initial camera direction is obvious.
    let _ = client.act(&PlayerAction::AimAt { dx: 1.0, dy: 0.25 }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let count_before = carried_item_count(&client.perception().await?);
    let nudges: [(f32, f32); 4] = [(0.0, 1.0), (1.0, 0.0), (-1.0, 0.0), (0.0, -1.0)];
    for attempt in 0..=nudges.len() {
        let drop_res = client.act(&PlayerAction::Drop).await?;
        ensure!(drop_res.ok, "Drop Videocam failed: {}", drop_res.detail);
        tokio::time::sleep(Duration::from_millis(600)).await;

        let p_after = client.perception().await?;
        let count_after = carried_item_count(&p_after);
        let room_now = p_after.player.as_ref().and_then(|pl| pl.room.clone());
        let still_carried = find_videocam_belt_slot(&p_after).is_some()
            || find_videocam_bag_slot(&p_after).is_some();
        if count_after < count_before || !still_carried {
            println!(
                "[verify-camera-feed] Confirmed Videocam drop (attempt={attempt}, carried {count_before}->{count_after}, room={room_now:?})"
            );
            return Ok(room_now);
        }

        if attempt < nudges.len() {
            let (dx, dy) = nudges[attempt];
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
    bail!("Videocam drop never left client_a's inventory after nudges")
}

fn latest_camera_feed_log_line(log_path: &Path) -> Option<String> {
    let contents = std::fs::read_to_string(log_path).ok()?;
    contents
        .lines()
        .rfind(|line| line.contains("CAMERA_FEED_UI:"))
        .map(ToOwned::to_owned)
}

fn extract_dir_token(line: &str) -> Option<String> {
    let idx = line.find("dir=(")?;
    let rest = &line[idx..];
    let end = rest.find(')')?;
    Some(rest[..=end].to_string())
}

async fn wait_for_camera_feed_log<F>(
    log_path: &Path,
    desc: &str,
    timeout: Duration,
    predicate: F,
) -> Result<String>
where
    F: Fn(&str) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(line) = latest_camera_feed_log_line(log_path)
            && predicate(&line)
        {
            return Ok(line);
        }
        if Instant::now() >= deadline {
            let latest = latest_camera_feed_log_line(log_path);
            bail!(
                "timed out waiting for CAMERA_FEED_UI ({desc}) in {}; latest={latest:?}",
                log_path.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// End-to-end 2-client verification for Spec 11 Lane 2 (Mission Truck `Camera Feed` & `ActiveViewpoint`).
pub async fn run_verify_camera_feed(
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

    // 1. Client B enters Truck UI first and stays on standby.
    println!("[verify-camera-feed] Client B entering Truck UI...");
    enter_truck_ui(client_b, "client_b").await?;

    // 2. Client A enters Truck UI, packs a Videocam, exits, and walks into a named room.
    println!("[verify-camera-feed] Client A entering Truck UI to pack Videocam...");
    enter_truck_ui(client_a, "client_a").await?;
    ensure_videocam_packed(client_a).await?;
    exit_truck_to_map(client_a, "client_a").await?;

    println!("[verify-camera-feed] Client A navigating into a named room...");
    let room_name = walk_into_named_room(client_a).await?;
    println!("[verify-camera-feed] Client A entered room: {room_name}");

    // 3. Client A deploys the Videocam (NV OFF).
    let drop_room = select_and_drop_videocam_off(client_a).await?;
    println!(
        "[verify-camera-feed] Videocam deployed in {:?}",
        drop_room.or(Some(room_name))
    );

    // 4. Client B switches to the Camera Feed tab.
    let cam_tab = wait_for_button(client_b, "Camera Feed", Duration::from_secs(10)).await?;
    let res = client_b
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(cam_tab),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        res.ok,
        "client_b failed clicking Camera Feed tab: {}",
        res.detail
    );

    // Wait for Camera Feed to become active (may initially be stuck on Bodycam because
    // SelectedCameraFeed is entity-sticky and Bodycam existed before Videocam was dropped).
    let line_initial = wait_for_camera_feed_log(
        &client_b_log,
        "CAMERA_FEED_UI active=true with viewport",
        Duration::from_secs(10),
        |l| l.contains("active=true") && l.contains("viewport=Some("),
    )
    .await?;
    println!("[verify-camera-feed] Initial active feed: {line_initial}");

    let line_nv_off = if line_initial.contains("kind=Videocam") {
        line_initial
    } else {
        let next_btn = wait_for_button(client_b, "->", Duration::from_secs(8)).await?;
        let r = client_b
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(next_btn),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(
            r.ok,
            "client_b failed clicking -> to reach Videocam: {}",
            r.detail
        );
        wait_for_camera_feed_log(
            &client_b_log,
            "active Videocam NV OFF with viewport",
            Duration::from_secs(10),
            |l| {
                l.contains("active=true")
                    && l.contains("kind=Videocam")
                    && l.contains("nv=false")
                    && l.contains("viewport=Some(")
            },
        )
        .await?
    };
    let initial_dir = extract_dir_token(&line_nv_off).unwrap_or_default();
    println!("[verify-camera-feed] Live NV OFF log: {line_nv_off}");

    tokio::time::sleep(Duration::from_millis(1500)).await;
    let shot_1 = artifacts_dir.join("01_camera_feed_nv_off.png");
    client_b.screenshot(&shot_1).await?;
    println!("[verify-camera-feed] Saved {}", shot_1.display());

    // 5. Toggle NV ON remotely and pan right twice.
    let nv_btn = wait_for_button(client_b, "NV: OFF", Duration::from_secs(8)).await?;
    let r = client_b
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(nv_btn),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "client_b failed clicking NV: OFF: {}", r.detail);

    let line_nv_on = wait_for_camera_feed_log(
        &client_b_log,
        "Videocam NV ON",
        Duration::from_secs(8),
        |l| l.contains("active=true") && l.contains("kind=Videocam") && l.contains("nv=true"),
    )
    .await?;
    println!("[verify-camera-feed] Live NV ON log: {line_nv_on}");

    for _ in 0..2 {
        let pan_btn = wait_for_button(client_b, "Pan >", Duration::from_secs(8)).await?;
        let r = client_b
            .act(&PlayerAction::ClickButton {
                entity_bits: Some(pan_btn),
                label: None,
                hold_secs: None,
            })
            .await?;
        ensure!(r.ok, "client_b failed clicking Pan >: {}", r.detail);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    let line_panned = wait_for_camera_feed_log(
        &client_b_log,
        "Videocam panned direction changed",
        Duration::from_secs(8),
        |l| {
            l.contains("active=true")
                && l.contains("kind=Videocam")
                && l.contains("nv=true")
                && extract_dir_token(l).is_some_and(|d| d != initial_dir)
        },
    )
    .await?;
    println!("[verify-camera-feed] Live NV ON + panned log: {line_panned}");

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let shot_2 = artifacts_dir.join("02_camera_feed_nv_on_panned.png");
    client_b.screenshot(&shot_2).await?;
    println!("[verify-camera-feed] Saved {}", shot_2.display());

    // 6. Switch to teammate Bodycam feed.
    let next_btn = wait_for_button(client_b, "->", Duration::from_secs(8)).await?;
    let r = client_b
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(next_btn),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(r.ok, "client_b failed clicking ->: {}", r.detail);

    let line_bodycam = wait_for_camera_feed_log(
        &client_b_log,
        "Bodycam active",
        Duration::from_secs(8),
        |l| l.contains("active=true") && l.contains("kind=Bodycam"),
    )
    .await?;
    println!("[verify-camera-feed] Live Bodycam log: {line_bodycam}");

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let shot_3 = artifacts_dir.join("03_camera_feed_bodycam.png");
    client_b.screenshot(&shot_3).await?;
    println!("[verify-camera-feed] Saved {}", shot_3.display());

    // 7. Exit Truck UI and confirm full-screen restoration.
    exit_truck_to_map(client_b, "client_b").await?;
    let line_restored = wait_for_camera_feed_log(
        &client_b_log,
        "CAMERA_FEED_UI active=false after Exit Truck",
        Duration::from_secs(8),
        |l| l.contains("active=false"),
    )
    .await?;
    println!("[verify-camera-feed] Restored log: {line_restored}");

    tokio::time::sleep(Duration::from_millis(1000)).await;
    let shot_4 = artifacts_dir.join("04_after_exit_truck_restored.png");
    client_b.screenshot(&shot_4).await?;
    println!("[verify-camera-feed] Saved {}", shot_4.display());

    cluster.assert_all_logs_clean()?;
    println!("[verify-camera-feed] PASS!");
    Ok(())
}
