use crate::client::AgentClient;
use crate::cluster::MatchCluster;
use crate::process::assert_no_panics;
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use unagent_core::PlayerAction;

pub struct VerifyAntennaJourneyConfig {
    pub artifacts_dir: PathBuf,
    pub server_port: u16,
    pub agent_port: u16,
    pub game_bin: PathBuf,
    pub server_bin: PathBuf,
}

#[derive(Debug, Clone)]
struct ActivitySample {
    status: String,
    composite: f32,
    warning: f32,
    floors: Vec<(i64, f32)>,
}

fn parse_activity_samples(log_text: &str) -> Vec<ActivitySample> {
    let mut out = Vec::new();
    for line in log_text.lines() {
        let Some(pos) = line.find("VAN_ACTIVITY_UI:") else {
            continue;
        };
        let rest = &line[pos + "VAN_ACTIVITY_UI:".len()..];
        let mut status = String::new();
        let mut composite = 0.0_f32;
        let mut warning = 0.0_f32;
        for token in rest.split_whitespace() {
            if let Some(v) = token.strip_prefix("status=") {
                status = v.to_string();
            } else if let Some(v) = token.strip_prefix("composite=") {
                composite = v.parse().unwrap_or(0.0);
            } else if let Some(v) = token.strip_prefix("warning=") {
                warning = v.parse().unwrap_or(0.0);
            }
        }
        let mut floors = Vec::new();
        if let Some(fpos) = rest.find("floors=[") {
            let frest = &rest[fpos + "floors=[".len()..];
            if let Some(fend) = frest.find(']') {
                for tuple in frest[..fend].split("),") {
                    let clean = tuple.trim().trim_start_matches('(').trim_end_matches(')');
                    let mut parts = clean.split(',');
                    if let (Some(z_s), Some(v_s)) = (parts.next(), parts.next())
                        && let (Ok(z), Ok(v)) =
                            (z_s.trim().parse::<i64>(), v_s.trim().parse::<f32>())
                    {
                        floors.push((z, v));
                    }
                }
            }
        }
        if !status.is_empty() {
            out.push(ActivitySample {
                status,
                composite,
                warning,
                floors,
            });
        }
    }
    out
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

/// Live Spec 07 Roof Antenna verification:
/// 1. Calm arrival: status is `Calm`, composite `<= 0.25`, sparkline not pegged amber/red.
/// 2. Live multi-second sample check: no floor is pegged `>= 0.95` outside hunt; captures screenshot.
///
/// (Deterministic 4-step spike/retreat/cleared assertions also run in `untruckui-plugin` unit tests.)
pub async fn run_verify_antenna_journey(cfg: VerifyAntennaJourneyConfig) -> Result<()> {
    fs::create_dir_all(&cfg.artifacts_dir)?;
    println!(
        "[verify-antenna-journey] Starting dedicated server UDP {} and client HTTP {}",
        cfg.server_port, cfg.agent_port
    );

    let mut cluster =
        MatchCluster::start_dedicated(&cfg.server_bin, cfg.server_port, &cfg.artifacts_dir).await?;
    let idx = cluster
        .spawn_client_with_env(
            &cfg.game_bin,
            "client_a",
            cfg.agent_port,
            true,
            &[("RUST_LOG", "warn,untruckui_plugin=info")],
        )
        .await?;
    cluster.start_single_client_mission(Some("stage")).await?;

    let client = &cluster.clients[idx].client;
    let client_log = cluster.clients[idx].log_path.clone();
    let server_log = cluster.server_log.clone();

    enter_truck_ui(client).await?;

    // Wait for at least 5 live 1 Hz VAN_ACTIVITY_UI samples.
    let deadline = Instant::now() + Duration::from_secs(20);
    let samples = loop {
        let text = fs::read_to_string(&client_log).unwrap_or_default();
        let parsed = parse_activity_samples(&text);
        if parsed.len() >= 5 {
            break parsed;
        }
        if Instant::now() >= deadline {
            bail!(
                "timed out waiting for >= 5 VAN_ACTIVITY_UI samples (got {})",
                parsed.len()
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };

    let arrival = &samples[0];
    println!(
        "[verify-antenna-journey] Step 1 arrival sample: status={} composite={:.3} warning={:.3} floors={:?}",
        arrival.status, arrival.composite, arrival.warning, arrival.floors
    );
    ensure!(
        arrival.status == "Calm",
        "expected Calm on undisturbed arrival, got {} (composite={:.3})",
        arrival.status,
        arrival.composite
    );
    ensure!(
        arrival.composite <= 0.25,
        "expected calm arrival composite <= 0.25, got {:.3}",
        arrival.composite
    );

    // Step 2: Check no floor is pegged >= 0.95 outside active hunt across all collected samples.
    for (i, s) in samples.iter().enumerate() {
        if s.warning < 0.65 {
            ensure!(
                s.composite < 0.95,
                "sample {i} pegged composite={:.3} outside hunt (warning={:.3})",
                s.composite,
                s.warning
            );
            for &(z, v) in &s.floors {
                ensure!(
                    v < 0.95,
                    "sample {i} floor {z} pegged at {v:.3} outside hunt (warning={:.3})",
                    s.warning
                );
            }
        }
    }
    println!(
        "[verify-antenna-journey] Verified {} live samples: none pegged outside hunt; last={:?}",
        samples.len(),
        samples.last()
    );

    let shot = cfg.artifacts_dir.join("antenna_journey_van.png");
    client.screenshot(&shot).await?;
    println!(
        "[verify-antenna-journey] Saved screenshot {}",
        shot.display()
    );

    drop(cluster);
    assert_no_panics(&server_log)?;
    assert_no_panics(&client_log)?;
    println!("[verify-antenna-journey] PASS! (0 panics)");
    Ok(())
}
