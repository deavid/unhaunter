use crate::client::AgentClient;
use crate::cluster::{ManagedClient, MatchCluster};
use crate::process::{ManagedProcess, assert_no_panics, read_log_tail, write_uuid_file};
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use unagent_core::PlayerAction;

pub struct VerifyLocationMapConfig {
    pub artifacts_dir: PathBuf,
    pub server_port: u16,
    pub agent_port: u16,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
}

async fn spawn_low_graphics_client(
    cluster: &mut MatchCluster,
    game_bin: &Path,
    name: &str,
    agent_port: u16,
) -> Result<usize> {
    let uuid_file = cluster.artifacts_dir.join(format!("{name}_id.txt"));
    let uuid = write_uuid_file(&uuid_file)?;
    let log_path = cluster.artifacts_dir.join(format!("{name}.log"));
    let join_addr = format!("127.0.0.1:{}", cluster.server_port);
    let agent_port_str = agent_port.to_string();
    let game_bin_str = game_bin.to_string_lossy().into_owned();
    let uuid_file_str = uuid_file.to_string_lossy().into_owned();

    let xvfb_args = vec![
        "-a".to_string(),
        "-s".to_string(),
        "-screen 0 1280x800x24".to_string(),
        game_bin_str,
        "--join".to_string(),
        join_addr,
        "--installation-id-file".to_string(),
        uuid_file_str,
        "--agent-port".to_string(),
        agent_port_str,
        "--low-graphics".to_string(),
        "--agent-audio-capture".to_string(),
    ];
    let envs = [("RUST_LOG", "warn,untruckui_plugin=info")];
    let mut process =
        ManagedProcess::spawn_with_options(name, "xvfb-run", &xvfb_args, &log_path, None, &envs)?;
    let client = AgentClient::new(agent_port);

    let health_deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = process.try_wait()? {
            let tail = read_log_tail(&log_path, 40);
            bail!("client '{name}' exited before /health became ready (status {status}):\n{tail}");
        }
        if client.probe_health().await {
            break;
        }
        if Instant::now() >= health_deadline {
            let tail = read_log_tail(&log_path, 40);
            bail!("timed out waiting for client '{name}' /health on port {agent_port}:\n{tail}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    client.wait_health(Duration::from_secs(5)).await?;

    let menu_deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = process.try_wait()? {
            let tail = read_log_tail(&log_path, 40);
            bail!("client '{name}' exited while waiting for MainMenu (status {status}):\n{tail}");
        }
        let last_ctx = match client.perception().await {
            Ok(p) if p.ui_context == "MainMenu" => break,
            Ok(p) => format!("{} (boot={})", p.ui_context, p.boot_state),
            Err(err) => format!("<err: {err}>"),
        };
        if Instant::now() >= menu_deadline {
            let tail = read_log_tail(&log_path, 40);
            bail!("timed out waiting for client '{name}' MainMenu (last={last_ctx}):\n{tail}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let idx = cluster.clients.len();
    cluster.clients.push(ManagedClient {
        name: name.to_string(),
        process,
        log_path,
        client,
        uuid,
    });
    Ok(idx)
}

async fn enter_truck_ui(client: &AgentClient) -> Result<()> {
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
            bail!("timed out entering Truck UI; in_game_ui={:?}", p.in_game_ui);
        }
        let dist = p.player.as_ref().map(|pl| {
            let dx = pl.position[0] - van_entry.position[0];
            let dy = pl.position[1] - van_entry.position[1];
            (dx * dx + dy * dy).sqrt()
        });
        if dist.is_some_and(|d| d <= 1.8) && last_interact.elapsed() >= Duration::from_secs(1) {
            let _ = client
                .act(&PlayerAction::Interact { entity_bits: None })
                .await?;
            last_interact = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn exit_truck_ui(client: &AgentClient) -> Result<()> {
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

    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let p = client.perception().await?;
        if p.in_game_ui.as_deref() != Some("Truck") {
            tokio::time::sleep(Duration::from_millis(400)).await;
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out exiting Truck UI");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn open_truck_tab(client: &AgentClient, tab_label: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let needle = tab_label.to_lowercase();
    let btn_bits = loop {
        let p = client.perception().await?;
        if let Some(btn) = p
            .ui_buttons
            .iter()
            .find(|b| !b.disabled && b.label.to_lowercase().contains(&needle))
        {
            break btn.entity_bits;
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out finding truck tab '{tab_label}'; buttons={:?}",
                p.ui_buttons
                    .iter()
                    .map(|b| (&b.label, b.disabled))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(btn_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        resp.ok,
        "failed to click tab '{tab_label}': {}",
        resp.detail
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ok(())
}

async fn pack_and_select_videocam_slot(client: &AgentClient) -> Result<u8> {
    let p0 = client.perception().await?;
    if let Some(slot) = p0.player.as_ref().and_then(|pl| {
        pl.belt
            .iter()
            .position(|s| s.as_ref().is_some_and(|g| g.kind == "Videocam"))
    }) {
        return Ok(slot as u8);
    }

    open_truck_tab(client, "Loadout").await?;
    let p1 = client.perception().await?;
    let cam_btn = p1
        .ui_buttons
        .iter()
        .find(|b| !b.disabled && b.label.eq_ignore_ascii_case("van_loadout:Videocam"))
        .cloned()
        .context("could not find enabled van_loadout:Videocam button")?;
    let click_resp = client
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(cam_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        click_resp.ok,
        "failed clicking van_loadout:Videocam: {}",
        click_resp.detail
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = client.perception().await?;
        if let Some(pl) = &p.player
            && let Some(slot) = pl
                .belt
                .iter()
                .position(|s| s.as_ref().is_some_and(|g| g.kind == "Videocam"))
        {
            return Ok(slot as u8);
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for Videocam in player belt");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn plant_videocam(client: &AgentClient, slot: u8) -> Result<()> {
    let _ = client
        .act(&PlayerAction::MoveDirection {
            dx: 1.0,
            dy: 0.0,
            run: Some(false),
            duration_secs: 0.8,
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(900)).await;

    let tap_resp = client.act(&PlayerAction::TapBeltSlot { slot }).await?;
    ensure!(
        tap_resp.ok,
        "TapBeltSlot({slot}) failed: {}",
        tap_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(400)).await;

    let _ = client
        .act(&PlayerAction::AimAt { dx: 1.0, dy: 0.35 })
        .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let nudges: [(f32, f32); 4] = [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)];
    for attempt in 0..=nudges.len() {
        let drop_resp = client.act(&PlayerAction::Drop).await?;
        ensure!(drop_resp.ok, "Drop Videocam failed: {}", drop_resp.detail);
        tokio::time::sleep(Duration::from_millis(600)).await;

        let p = client.perception().await?;
        let still_on_belt = p.player.as_ref().is_some_and(|pl| {
            pl.belt[slot as usize]
                .as_ref()
                .is_some_and(|g| g.kind == "Videocam")
        });
        if !still_on_belt {
            println!("[verify-location-map] Planted Videocam on attempt={attempt}");
            return Ok(());
        }
        if attempt < nudges.len() {
            let (dx, dy) = nudges[attempt];
            let _ = client
                .act(&PlayerAction::MoveDirection {
                    dx,
                    dy,
                    run: Some(false),
                    duration_secs: 0.5,
                })
                .await?;
            tokio::time::sleep(Duration::from_millis(650)).await;
        }
    }
    bail!("Videocam remained in belt slot {slot} after drop attempts");
}

async fn wait_for_log_line(log_path: &Path, needle: &str, timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    loop {
        let text = fs::read_to_string(log_path).unwrap_or_default();
        if let Some(line) = text.lines().rfind(|l| l.contains(needle)) {
            return Ok(line.to_string());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for log line containing '{needle}'");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn run_verify_location_map(cfg: VerifyLocationMapConfig) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir)?;
    println!(
        "[verify-location-map] Starting dedicated server UDP {} and --low-graphics client HTTP {}",
        cfg.server_port, cfg.agent_port
    );

    let mut cluster =
        MatchCluster::start_dedicated(&cfg.server_bin, cfg.server_port, &cfg.artifacts_dir).await?;
    let idx =
        spawn_low_graphics_client(&mut cluster, &cfg.game_bin, "client_a", cfg.agent_port).await?;
    cluster.start_single_client_mission(Some("willow")).await?;

    let client = &cluster.clients[idx].client;
    let client_log = cluster.clients[idx].log_path.clone();
    let server_log = cluster.server_log.clone();

    // 1. Enter Van UI, open Location Map, verify static schematic renders cleanly.
    enter_truck_ui(client).await?;
    open_truck_tab(client, "Location Map").await?;

    let bp_line = wait_for_log_line(
        &client_log,
        "LOCATION_MAP_BLUEPRINT_READY:",
        Duration::from_secs(15),
    )
    .await?;
    println!("[verify-location-map] {bp_line}");

    let sync_line_1 = wait_for_log_line(
        &client_log,
        "LOCATION_MAP_FEED_SYNC:",
        Duration::from_secs(15),
    )
    .await?;
    println!("[verify-location-map] Initial feed sync: {sync_line_1}");

    // Verify floor badge and feed switcher buttons are visible in UI.
    let p_map1 = client.perception().await?;
    let has_floor_btn = p_map1.ui_buttons.iter().any(|b| {
        b.label.contains("0P 0G")
            && (b.label.contains("F0") || b.label.contains("F1") || b.label.contains("B1"))
    });
    ensure!(
        has_floor_btn,
        "expected floor occupancy button in Location Map, buttons={:?}",
        p_map1
            .ui_buttons
            .iter()
            .map(|b| &b.label)
            .collect::<Vec<_>>()
    );
    ensure!(
        p_map1
            .ui_buttons
            .iter()
            .any(|b| b.label.contains("Watch Feed")),
        "expected Watch Feed button in Location Map"
    );

    tokio::time::sleep(Duration::from_millis(700)).await;
    let shot_overview = cfg.artifacts_dir.join("location_map_overview.png");
    client.screenshot(&shot_overview).await?;
    println!(
        "[verify-location-map] Saved screenshot #1: {}",
        shot_overview.display()
    );

    // 2. Pack Videocam, exit Van, plant Videocam outside, re-enter Van & open Location Map.
    let cam_slot = pack_and_select_videocam_slot(client).await?;
    exit_truck_ui(client).await?;
    plant_videocam(client, cam_slot).await?;

    enter_truck_ui(client).await?;
    open_truck_tab(client, "Location Map").await?;

    let deadline = Instant::now() + Duration::from_secs(15);
    let cam_sync_line = loop {
        let text = fs::read_to_string(&client_log).unwrap_or_default();
        if let Some(line) = text
            .lines()
            .rfind(|l| l.contains("LOCATION_MAP_FEED_SYNC:") && l.contains("CAM 01"))
        {
            break line.to_string();
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for LOCATION_MAP_FEED_SYNC with 'CAM 01'");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    println!("[verify-location-map] Camera feed sync: {cam_sync_line}");
    ensure!(
        cam_sync_line.contains("1/1") && cam_sync_line.contains("CAM 01"),
        "expected '1/1 · CAM 01' in feed sync log: {cam_sync_line}"
    );
    ensure!(
        cam_sync_line.contains("gear=1"),
        "expected gear=1 floor badge in log: {cam_sync_line}"
    );

    let p_map2 = client.perception().await?;
    let has_1g_badge = p_map2.ui_buttons.iter().any(|b| b.label.contains("1G"));
    ensure!(
        has_1g_badge,
        "expected floor badge with '1G' after planting Videocam, buttons={:?}",
        p_map2
            .ui_buttons
            .iter()
            .map(|b| &b.label)
            .collect::<Vec<_>>()
    );

    tokio::time::sleep(Duration::from_millis(700)).await;
    let shot_with_cam = cfg.artifacts_dir.join("location_map_with_cam.png");
    client.screenshot(&shot_with_cam).await?;
    println!(
        "[verify-location-map] Saved screenshot #2: {}",
        shot_with_cam.display()
    );

    drop(cluster);
    assert_no_panics(&server_log)?;
    assert_no_panics(&client_log)?;
    println!("[verify-location-map] PASS! (0 panics)");
    Ok(())
}
