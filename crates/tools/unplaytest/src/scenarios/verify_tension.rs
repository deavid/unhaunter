use crate::cluster::MatchCluster;
use crate::process::{ManagedProcess, read_log_tail};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use unagent_core::{
    AutopilotGoal, PlayerAction, PlayerPerception, TimelineEvent, VisibleEntityInfo,
};

/// Configuration for the `verify-tension` end-to-end scenario.
pub struct VerifyTensionConfig {
    pub artifacts_dir: PathBuf,
    pub server_port: u16,
    pub agent_base_port: u16,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
}

fn find_free_x_display() -> Result<u32> {
    for n in 92..=140 {
        let lock = format!("/tmp/.X{n}-lock");
        let sock = format!("/tmp/.X11-unix/X{n}");
        if !Path::new(&lock).exists() && !Path::new(&sock).exists() {
            return Ok(n);
        }
    }
    bail!("no free X display found in range :92..=:140")
}

async fn start_xvfb(display_num: u32, log_path: &Path) -> Result<ManagedProcess> {
    let display_arg = format!(":{display_num}");
    let mut proc = ManagedProcess::spawn(
        "xvfb_client_b",
        "Xvfb",
        [
            &display_arg,
            "-screen",
            "0",
            "1280x800x24",
            "-nolisten",
            "tcp",
        ],
        log_path,
    )?;

    let lock_file = PathBuf::from(format!("/tmp/.X{display_num}-lock"));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = proc.try_wait()? {
            let tail = read_log_tail(log_path, 30);
            bail!("Xvfb :{display_num} exited prematurely ({status}):\n{tail}");
        }
        if lock_file.exists() {
            // Brief settle so the abstract X11 socket is listening before clients connect.
            tokio::time::sleep(Duration::from_millis(200)).await;
            return Ok(proc);
        }
        if Instant::now() >= deadline {
            let tail = read_log_tail(log_path, 30);
            bail!("timed out waiting for Xvfb :{display_num} lock:\n{tail}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn parse_spawned_orb_active_counts(server_log: &Path) -> Result<Vec<(usize, usize, String)>> {
    let bytes = fs::read(server_log)
        .with_context(|| format!("failed to read server log {}", server_log.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let mut counts = Vec::new();
    for line in text.lines() {
        if !line.contains("Spawned MiasmaHazardOrb") {
            continue;
        }
        let Some(idx) = line.find("active=") else {
            continue;
        };
        let rest = &line[idx + "active=".len()..];
        let token = rest.split_whitespace().next().unwrap_or("");
        let Some((cur_s, max_s)) = token.split_once('/') else {
            continue;
        };
        let cur: usize = cur_s
            .parse()
            .with_context(|| format!("failed to parse active current count from line: {line}"))?;
        let max: usize = max_s
            .parse()
            .with_context(|| format!("failed to parse active max count from line: {line}"))?;
        counts.push((cur, max, line.to_string()));
    }
    Ok(counts)
}

fn extract_orb_server_lines(server_log: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(server_log) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|l| l.contains("MiasmaHazardOrb"))
        .map(ToString::to_string)
        .collect()
}

fn player_health(p: &PlayerPerception) -> Option<f32> {
    p.player.as_ref()?.vitals.as_ref().map(|v| v.health)
}

fn nearest_visible_orb(p: &PlayerPerception) -> Option<VisibleEntityInfo> {
    p.visible_entities
        .iter()
        .filter(|e| e.kind == "miasma_hazard_orb")
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
        .cloned()
}

fn dist_xy(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    (dx * dx + dy * dy).sqrt()
}

/// Run the environmental tension v2 verification scenario.
pub async fn run_verify_tension(cfg: VerifyTensionConfig) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir).with_context(|| {
        format!(
            "failed to create artifacts directory {}",
            cfg.artifacts_dir.display()
        )
    })?;

    // 1. Start Xvfb for Client B first so drop order shuts down cluster before Xvfb.
    let display_num = find_free_x_display()?;
    let display_str = format!(":{display_num}");
    let xvfb_log = cfg.artifacts_dir.join("xvfb_client_b.log");
    let xvfb_b = start_xvfb(display_num, &xvfb_log).await?;
    eprintln!("[verify-tension] started Xvfb on {display_str}");

    // 2. Start dedicated server with forced high agitation.
    let mut cluster = MatchCluster::start_dedicated_with_envs(
        &cfg.server_bin,
        cfg.server_port,
        &cfg.artifacts_dir,
        &[("UNHAUNTER_TEST_FORCE_HIGH_AGITATION", "1")],
    )
    .await?;
    eprintln!(
        "[verify-tension] dedicated server ready on port {} (UNHAUNTER_TEST_FORCE_HIGH_AGITATION=1)",
        cfg.server_port
    );

    // 3. Start Client A (standard xvfb-run) and Client B (explicit Xvfb display for x11grab).
    cluster
        .spawn_client(&cfg.game_bin, "client_a", cfg.agent_base_port, true)
        .await?;
    cluster
        .spawn_client_on_display(
            &cfg.game_bin,
            "client_b",
            cfg.agent_base_port + 1,
            true,
            Some(&display_str),
        )
        .await?;
    eprintln!(
        "[verify-tension] clients ready (client_a={}, client_b={} on {display_str})",
        cfg.agent_base_port,
        cfg.agent_base_port + 1
    );

    // 4. Connect, join lobby, start mission, wait for InGame+Ready + sprite/camera hydration.
    cluster.join_lobby_and_start_mission().await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let client_a = cluster.clients[0].client.clone();
    let client_b = cluster.clients[1].client.clone();

    // 4b. Wait briefly while Client B stays outside behind the Van until at least one orb
    // spawns server-side, then capture `outside_los_check.png` to verify zero wall-bleed.
    let outside_wait_deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < outside_wait_deadline {
        if !extract_orb_server_lines(&cluster.server_log).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let outside_los_png = cfg.artifacts_dir.join("outside_los_check.png");
    client_b.screenshot(&outside_los_png).await?;
    eprintln!(
        "[verify-tension] captured outside_los_check.png (server orb lines={})",
        extract_orb_server_lines(&cluster.server_log).len()
    );

    // 5. Explore house on both clients until Client B sees a miasma_hazard_orb in clear LoS.
    let explore_goal = AutopilotGoal::ExploreHouse {
        target_rooms: Some(8),
        max_duration_secs: Some(90.0),
        return_to_truck: false,
    };
    client_a.set_autopilot(&explore_goal).await?;
    client_b.set_autopilot(&explore_goal).await?;
    eprintln!("[verify-tension] autopilot ExploreHouse started on both clients");

    let detect_deadline = Instant::now() + Duration::from_secs(90);
    let mut last_log = Instant::now() - Duration::from_secs(10);
    let (seen_p_b, first_orb) = loop {
        let p_b = client_b.perception().await?;
        if let Some(orb) = nearest_visible_orb(&p_b).filter(|o| o.visibility > 0.05) {
            break (p_b, orb);
        }

        let ap_b = client_b.get_autopilot().await?;
        if ap_b.completed
            && p_b
                .player
                .as_ref()
                .and_then(|pl| pl.room.as_ref())
                .is_none()
        {
            // Re-trigger exploration if autopilot finished before entering a room.
            client_b.set_autopilot(&explore_goal).await?;
        }

        if last_log.elapsed() >= Duration::from_secs(5) {
            let p_a = client_a.perception().await?;
            let spawn_lines = extract_orb_server_lines(&cluster.server_log);
            eprintln!(
                "[verify-tension] waiting for Client B to see orb: client_a(pos={:?}, room={:?}) client_b(pos={:?}, room={:?}, phase={}, orbs_in_server_log={})",
                p_a.player.as_ref().map(|pl| pl.position),
                p_a.player.as_ref().and_then(|pl| pl.room.as_deref()),
                p_b.player.as_ref().map(|pl| pl.position),
                p_b.player.as_ref().and_then(|pl| pl.room.as_deref()),
                ap_b.phase,
                spawn_lines.len(),
            );
            last_log = Instant::now();
        }

        if Instant::now() >= detect_deadline {
            let p_a = client_a.perception().await?;
            let orb_lines = extract_orb_server_lines(&cluster.server_log);
            bail!(
                "timed out waiting for Client B to observe miasma_hazard_orb within 90s.\n\
                 client_a: pos={:?} room={:?} visible={:?}\n\
                 client_b: pos={:?} room={:?} visible={:?}\n\
                 server MiasmaHazardOrb lines ({}):\n{}",
                p_a.player.as_ref().map(|pl| pl.position),
                p_a.player.as_ref().and_then(|pl| pl.room.as_ref()),
                p_a.visible_entities
                    .iter()
                    .map(|e| (&e.kind, e.distance))
                    .collect::<Vec<_>>(),
                p_b.player.as_ref().map(|pl| pl.position),
                p_b.player.as_ref().and_then(|pl| pl.room.as_ref()),
                p_b.visible_entities
                    .iter()
                    .map(|e| (&e.kind, e.distance))
                    .collect::<Vec<_>>(),
                orb_lines.len(),
                orb_lines.join("\n")
            );
        }

        tokio::time::sleep(Duration::from_millis(300)).await;
    };

    // 6. Stop Client B so it holds position watching the orb drift; aim toward orb, capture PNG + 6s MP4.
    client_b.set_autopilot(&AutopilotGoal::Idle).await?;
    client_b.act(&PlayerAction::Stop).await?;
    if let Some(pl) = &seen_p_b.player {
        let dx = first_orb.position[0] - pl.position[0];
        let dy = first_orb.position[1] - pl.position[1];
        if dx.hypot(dy) > 0.05 {
            let _ = client_b.act(&PlayerAction::AimAt { dx, dy }).await;
        }
    }
    let pre_hit_health =
        player_health(&seen_p_b).context("Client B missing vitals.health when orb was spotted")?;
    eprintln!(
        "[verify-tension] Client B spotted orb at {:?} (dist={:.2}, vis={:.4}), pre_hit_health={:.1}",
        first_orb.position, first_orb.distance, first_orb.visibility, pre_hit_health
    );

    let orb_visible_png = cfg.artifacts_dir.join("orb_visible.png");
    client_b.screenshot(&orb_visible_png).await?;

    let wisp_drift_mp4 = cfg.artifacts_dir.join("wisp_drift.mp4");
    let display_input = display_str.clone();
    let mp4_out = wisp_drift_mp4.clone();
    let ffmpeg_res = tokio::task::spawn_blocking(move || {
        Command::new("ffmpeg")
            .args([
                "-y",
                "-f",
                "x11grab",
                "-video_size",
                "1280x800",
                "-framerate",
                "15",
                "-t",
                "6",
                "-i",
                &display_input,
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4_out)
            .output()
    })
    .await
    .context("ffmpeg task panicked")?
    .context("failed to execute ffmpeg x11grab")?;
    ensure!(
        ffmpeg_res.status.success(),
        "ffmpeg x11grab failed ({}): {}",
        ffmpeg_res.status,
        String::from_utf8_lossy(&ffmpeg_res.stderr)
    );
    let mp4_meta = fs::metadata(&wisp_drift_mp4)
        .with_context(|| format!("missing video artifact {}", wisp_drift_mp4.display()))?;
    ensure!(
        mp4_meta.len() > 1024,
        "wisp_drift.mp4 is suspiciously small ({} bytes)",
        mp4_meta.len()
    );
    eprintln!(
        "[verify-tension] recorded {} ({} bytes)",
        wisp_drift_mp4.display(),
        mp4_meta.len()
    );

    // 7. Check server spawn cap across all Spawned MiasmaHazardOrb log lines.
    let spawn_counts = parse_spawned_orb_active_counts(&cluster.server_log)?;
    ensure!(
        !spawn_counts.is_empty(),
        "expected at least 1 'Spawned MiasmaHazardOrb' line in {}",
        cluster.server_log.display()
    );
    for (cur, max, line) in &spawn_counts {
        ensure!(
            (1..=3).contains(cur),
            "orb active count out of 1..=3 cap ({cur}/{max}): {line}"
        );
    }
    eprintln!(
        "[verify-tension] verified {} orb spawn lines, all active counts in 1..=3",
        spawn_counts.len()
    );

    // 8. Steer Client B into an orb until health drops by >= 14.0 from pre_hit_health.
    let hit_deadline = Instant::now() + Duration::from_secs(40);
    let mut no_orb_since: Option<Instant> = None;
    let mut last_steer = Instant::now() - Duration::from_secs(5);

    let hit_health = loop {
        let p_b = client_b.perception().await?;
        let cur_health =
            player_health(&p_b).context("Client B lost vitals while waiting for orb hit")?;
        if pre_hit_health - cur_health >= 14.0 {
            break cur_health;
        }

        if let Some(orb) = nearest_visible_orb(&p_b) {
            no_orb_since = None;
            if let Some(pl) = &p_b.player {
                let d = dist_xy(pl.position, orb.position);
                if last_steer.elapsed() >= Duration::from_millis(250) {
                    if d <= 1.6 {
                        let dx = orb.position[0] - pl.position[0];
                        let dy = orb.position[1] - pl.position[1];
                        let _ = client_b
                            .act(&PlayerAction::MoveDirection {
                                dx,
                                dy,
                                run: Some(true),
                                duration_secs: 0.35,
                            })
                            .await;
                    } else {
                        let _ = client_b
                            .act(&PlayerAction::MoveTo {
                                x: orb.position[0],
                                y: orb.position[1],
                                z: Some(orb.position[2]),
                                run: Some(true),
                            })
                            .await;
                    }
                    last_steer = Instant::now();
                }
            }
        } else {
            let missing_for = no_orb_since.get_or_insert_with(Instant::now).elapsed();
            if missing_for >= Duration::from_secs(4) {
                // Temporarily explore if the orb expired out of sight.
                let ap = client_b.get_autopilot().await?;
                if matches!(ap.goal, AutopilotGoal::Idle) || ap.completed {
                    let _ = client_b.set_autopilot(&explore_goal).await;
                }
            }
        }

        if Instant::now() >= hit_deadline {
            let orb_lines = extract_orb_server_lines(&cluster.server_log);
            bail!(
                "timed out waiting for Client B orb hit (pre_hit_health={pre_hit_health:.1}, cur_health={cur_health:.1}).\n\
                 client_b pos={:?} room={:?} visible={:?}\n\
                 server MiasmaHazardOrb lines:\n{}",
                p_b.player.as_ref().map(|pl| pl.position),
                p_b.player.as_ref().and_then(|pl| pl.room.as_ref()),
                p_b.visible_entities
                    .iter()
                    .map(|e| (&e.kind, e.distance))
                    .collect::<Vec<_>>(),
                orb_lines.join("\n")
            );
        }

        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    let _ = client_b.set_autopilot(&AutopilotGoal::Idle).await;
    let _ = client_b.act(&PlayerAction::Stop).await;

    let after_hit_png = cfg.artifacts_dir.join("after_hit.png");
    client_b.screenshot(&after_hit_png).await?;

    // Wait 1.5s and verify health stayed dropped (no LocallyOwned overwrite/revert).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let post_wait_p = client_b.perception().await?;
    let post_wait_health =
        player_health(&post_wait_p).context("Client B missing vitals after post-hit wait")?;
    ensure!(
        pre_hit_health - post_wait_health >= 14.0,
        "Client B health reverted after hit! pre={pre_hit_health:.1}, hit={hit_health:.1}, post_wait={post_wait_health:.1}"
    );

    // Verify Client B timeline has HealthDamaged event and save it.
    let timeline_b = client_b.timeline(None).await?;
    let timeline_path = cfg.artifacts_dir.join("client_b_timeline.json");
    fs::write(&timeline_path, serde_json::to_string_pretty(&timeline_b)?)?;
    let health_damaged_events: Vec<_> = timeline_b
        .entries
        .iter()
        .filter(|e| matches!(e.event, TimelineEvent::HealthDamaged { .. }))
        .collect();
    ensure!(
        !health_damaged_events.is_empty(),
        "Client B timeline missing HealthDamaged event (saved at {})",
        timeline_path.display()
    );

    // Verify server log confirms consume-on-hit despawn.
    let orb_lines = extract_orb_server_lines(&cluster.server_log);
    let hit_lines: Vec<_> = orb_lines
        .iter()
        .filter(|l| l.contains("MiasmaHazardOrb hit player"))
        .cloned()
        .collect();
    ensure!(
        !hit_lines.is_empty(),
        "server log missing 'MiasmaHazardOrb hit player' confirmation:\n{}",
        orb_lines.join("\n")
    );

    cluster.assert_all_logs_clean()?;

    let summary = json!({
        "pre_hit_health": pre_hit_health,
        "hit_health": hit_health,
        "post_wait_health": post_wait_health,
        "health_drop": pre_hit_health - post_wait_health,
        "spawn_log_count": spawn_counts.len(),
        "spawn_active_counts": spawn_counts.iter().map(|(c, m, _)| format!("{c}/{m}")).collect::<Vec<_>>(),
        "server_hit_lines": hit_lines,
        "health_damaged_events": health_damaged_events,
        "artifacts": {
            "orb_visible_png": orb_visible_png,
            "wisp_drift_mp4": wisp_drift_mp4,
            "after_hit_png": after_hit_png,
            "client_b_timeline_json": timeline_path,
            "server_log": cluster.server_log.clone(),
        },
        "logs_clean": true,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    // Clean shutdown: drop cluster (clients + dedicated server) before Xvfb.
    drop(cluster);
    drop(xvfb_b);

    Ok(())
}
