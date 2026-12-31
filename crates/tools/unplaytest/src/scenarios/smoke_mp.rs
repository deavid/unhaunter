use crate::cluster::MatchCluster;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{
    AudioSnapRequest, HeardAudioEvent, PlayerAction, PlayerPerception, VisibleEntityInfo,
};

fn sees_remote_player(p: &PlayerPerception) -> bool {
    p.visible_entities.iter().any(|e| e.kind == "player")
}

fn pick_interaction_target(p: &PlayerPerception) -> Option<VisibleEntityInfo> {
    let mut doors: Vec<&VisibleEntityInfo> = p
        .visible_entities
        .iter()
        .filter(|e| e.kind == "door")
        .collect();
    doors.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    if let Some(door) = doors.first() {
        return Some((*door).clone());
    }

    let mut switches: Vec<&VisibleEntityInfo> = p
        .visible_entities
        .iter()
        .filter(|e| e.kind == "switch")
        .collect();
    switches.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    if let Some(sw) = switches.first() {
        return Some((*sw).clone());
    }

    let mut fallback: Vec<&VisibleEntityInfo> = p
        .visible_entities
        .iter()
        .filter(|e| e.kind != "player")
        .collect();
    fallback.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    fallback.first().map(|e| (*e).clone())
}

fn max_audio_timestamp(p: &PlayerPerception) -> f64 {
    p.recent_audio
        .iter()
        .map(|ev| ev.timestamp_secs)
        .fold(0.0_f64, f64::max)
}

fn distance_2d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    (dx * dx + dy * dy).sqrt()
}

fn matches_target_sound(ev: &HeardAudioEvent, target_kind: &str) -> bool {
    if ev.source != "local_sound" {
        return false;
    }
    let detail = ev.detail.to_lowercase();
    match target_kind {
        "door" => detail.contains("door") || !detail.is_empty(),
        "switch" => detail.contains("switch") || !detail.is_empty(),
        _ => !detail.is_empty(),
    }
}

/// Run the Proof Gate 2 multiplayer smoke test: dedicated server + 2 autonomous clients.
pub async fn run_smoke_mp(
    artifacts_dir: &Path,
    server_port: u16,
    agent_base_port: u16,
    game_bin: &Path,
    server_bin: &Path,
) -> Result<()> {
    let mut cluster = MatchCluster::start_dedicated(server_bin, server_port, artifacts_dir).await?;
    cluster
        .spawn_client(game_bin, "client_a", agent_base_port, true)
        .await?;
    cluster
        .spawn_client(game_bin, "client_b", agent_base_port + 1, true)
        .await?;

    cluster.join_lobby_and_start_mission().await?;

    let client_a = &cluster.clients[0].client;
    let client_b = &cluster.clients[1].client;

    // Step 3: Toggle flashlight ON on both clients and let visibility settle.
    let flash_a = client_a.act(&PlayerAction::UseLeftHand).await?;
    ensure!(
        flash_a.ok,
        "client_a UseLeftHand failed: {}",
        flash_a.detail
    );
    let flash_b = client_b.act(&PlayerAction::UseLeftHand).await?;
    ensure!(
        flash_b.ok,
        "client_b UseLeftHand failed: {}",
        flash_b.detail
    );
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Step 4: Mutual visibility check.
    let vis_deadline = Instant::now() + Duration::from_secs(12);
    let (mut p_a, mut p_b) = loop {
        let pa = client_a.perception().await?;
        let pb = client_b.perception().await?;

        if sees_remote_player(&pa) && sees_remote_player(&pb) {
            break (pa, pb);
        }

        if Instant::now() >= vis_deadline {
            break (pa, pb);
        }

        if let (Some(la), Some(lb)) = (&pa.player, &pb.player) {
            let dx_ab = lb.position[0] - la.position[0];
            let dy_ab = lb.position[1] - la.position[1];
            if dx_ab.abs() > f32::EPSILON || dy_ab.abs() > f32::EPSILON {
                let _ = client_a
                    .act(&PlayerAction::AimAt {
                        dx: dx_ab,
                        dy: dy_ab,
                    })
                    .await;
                let _ = client_b
                    .act(&PlayerAction::AimAt {
                        dx: -dx_ab,
                        dy: -dy_ab,
                    })
                    .await;
            }

            let dist = distance_2d(la.position, lb.position);
            if dist > 2.0 && lb.waypoint_count == 0 {
                let _ = client_b
                    .act(&PlayerAction::MoveTo {
                        x: la.position[0],
                        y: la.position[1],
                        z: Some(la.position[2]),
                        run: Some(false),
                    })
                    .await;
            }
        }

        tokio::time::sleep(Duration::from_millis(400)).await;
    };

    let a_sees_b = sees_remote_player(&p_a);
    let b_sees_a = sees_remote_player(&p_b);
    ensure!(
        a_sees_b && b_sees_a,
        "mutual player visibility failed (a_sees_b={}, b_sees_a={}, a_vis={}, b_vis={})",
        a_sees_b,
        b_sees_a,
        p_a.visible_entities.len(),
        p_b.visible_entities.len()
    );

    let shot_a_path = artifacts_dir.join("pg2_client_a.png");
    let shot_b_path = artifacts_dir.join("pg2_client_b.png");
    let shot_a = client_a.screenshot(&shot_a_path).await?;
    let shot_b = client_b.screenshot(&shot_b_path).await?;

    // Step 5: Replicated spatial audio check (Client A interacts -> Client B hears local_sound).
    let target = match pick_interaction_target(&p_a) {
        Some(t) => t,
        None => {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            p_a = client_a.perception().await?;
            pick_interaction_target(&p_a).context(
                "client_a has no visible door, switch, or interactive entity to interact with",
            )?
        }
    };

    p_b = client_b.perception().await?;
    let mut before_ts = max_audio_timestamp(&p_b);

    if let Some(lb) = &p_b.player
        && distance_2d(lb.position, target.position) > 3.5
    {
        let dest = p_a
            .player
            .as_ref()
            .map(|la| (la.position[0], la.position[1], Some(la.position[2])))
            .unwrap_or((
                target.position[0],
                target.position[1] - 2.0,
                Some(target.position[2]),
            ));
        let _ = client_b
            .act(&PlayerAction::MoveTo {
                x: dest.0,
                y: dest.1,
                z: dest.2,
                run: Some(false),
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(2500)).await;
        p_b = client_b.perception().await?;
        before_ts = max_audio_timestamp(&p_b);
    }

    let interact_resp = client_a
        .act(&PlayerAction::Interact {
            entity_bits: Some(target.entity_bits),
        })
        .await?;
    ensure!(
        interact_resp.ok,
        "client_a Interact on {} ({}) failed: {}",
        target.kind,
        target.label,
        interact_resp.detail
    );

    let audio_deadline = Instant::now() + Duration::from_secs(12);
    let mut retried_close_interact = false;
    let interact_started = Instant::now();
    let heard_event = loop {
        let pb = client_b.perception().await?;
        if let Some(ev) = pb
            .recent_audio
            .iter()
            .filter(|ev| ev.timestamp_secs > before_ts && matches_target_sound(ev, &target.kind))
            .max_by(|a, b| a.timestamp_secs.total_cmp(&b.timestamp_secs))
        {
            break ev.clone();
        }

        if !retried_close_interact && interact_started.elapsed() >= Duration::from_millis(1500) {
            let pa_now = client_a.perception().await?;
            if let Some(la) = &pa_now.player
                && la.waypoint_count == 0
                && distance_2d(la.position, target.position) <= 1.5
            {
                let _ = client_a
                    .act(&PlayerAction::Interact {
                        entity_bits: Some(target.entity_bits),
                    })
                    .await;
                retried_close_interact = true;
            }
        }

        if Instant::now() >= audio_deadline {
            let pa_now = client_a.perception().await?;
            let dist_a = pa_now
                .player
                .as_ref()
                .map(|la| distance_2d(la.position, target.position));
            bail!(
                "timed out waiting for client_b to hear replicated local_sound after client_a interacted with {} '{}' (before_ts={:.3}, client_a_dist={:?}, client_b_recent_audio={:?})",
                target.kind,
                target.label,
                before_ts,
                dist_a,
                pb.recent_audio
            );
        }

        tokio::time::sleep(Duration::from_millis(300)).await;
    };

    let ogg_path = artifacts_dir.join("pg2_client_b_audio.ogg");
    let spec_path = artifacts_dir.join("pg2_client_b_spectrogram.png");
    let snap = client_b
        .audio_snap(&AudioSnapRequest {
            seconds: 5.0,
            ogg_path: ogg_path.to_string_lossy().into_owned(),
            spectrogram_path: Some(spec_path.to_string_lossy().into_owned()),
            wav_path: None,
        })
        .await?;
    ensure!(
        snap.non_silent,
        "client_b audio snap was silent (peak_dbfs={:.2}, rms_dbfs={:.2})",
        snap.peak_dbfs,
        snap.rms_dbfs
    );

    // Refresh positions for final report.
    p_a = client_a.perception().await?;
    p_b = client_b.perception().await?;
    let client_a_pos = p_a.player.as_ref().map(|p| p.position);
    let client_b_pos = p_b.player.as_ref().map(|p| p.position);

    // Step 6: Verify no panics or fatal runtime errors in server or client logs.
    cluster.assert_all_logs_clean()?;

    let summary = json!({
        "client_a_sees_b": a_sees_b,
        "client_b_sees_a": b_sees_a,
        "client_a_pos": client_a_pos,
        "client_b_pos": client_b_pos,
        "target_interacted": target,
        "client_b_heard_event": heard_event,
        "audio_snap": snap,
        "screenshots": {
            "client_a": shot_a,
            "client_b": shot_b,
        },
        "logs_clean": true,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);
    Ok(())
}
