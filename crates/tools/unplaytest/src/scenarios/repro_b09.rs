use crate::cluster::MatchCluster;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use unagent_core::{AudioSnapRequest, HeardAudioEvent, PlayerAction, PlayerPerception};

pub(crate) fn band_peak_dbfs(ogg_path: &Path, freq_hz: f32, window_secs: f32) -> Result<f32> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(ogg_path)
        .args(["-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1"])
        .output()
        .with_context(|| format!("failed to invoke ffmpeg on {}", ogg_path.display()))?;

    ensure!(
        output.status.success(),
        "ffmpeg failed on {} (status={}): {}",
        ogg_path.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let samples: Vec<f32> = output
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    ensure!(
        !samples.is_empty(),
        "ffmpeg produced 0 audio samples from {}",
        ogg_path.display()
    );

    let sample_rate = 48_000.0_f64;
    let window_samples = ((window_secs as f64) * sample_rate).round().max(1.0) as usize;
    let omega = 2.0 * std::f64::consts::PI * (freq_hz as f64) / sample_rate;
    let coeff = 2.0 * omega.cos();

    let goertzel_dbfs = |win: &[f32]| -> f32 {
        let mut s_prev = 0.0_f64;
        let mut s_prev2 = 0.0_f64;
        for &x in win {
            let s = (x as f64) + coeff * s_prev - s_prev2;
            s_prev2 = s_prev;
            s_prev = s;
        }
        let power = (s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2).max(0.0);
        let n = win.len() as f64;
        let norm_power = (4.0 * power) / (n * n);
        (10.0 * norm_power.max(1e-12).log10()) as f32
    };

    let peak_dbfs = if samples.len() >= window_samples {
        samples
            .chunks_exact(window_samples)
            .map(goertzel_dbfs)
            .fold(f32::NEG_INFINITY, f32::max)
    } else {
        goertzel_dbfs(&samples)
    };

    Ok(peak_dbfs)
}

fn max_audio_ts(p: &PlayerPerception) -> f64 {
    p.recent_audio
        .iter()
        .map(|e| e.timestamp_secs)
        .fold(0.0_f64, f64::max)
}

fn find_ding_event(p: &PlayerPerception, after_ts: f64) -> Option<HeardAudioEvent> {
    p.recent_audio
        .iter()
        .find(|e| e.timestamp_secs > after_ts && e.detail.to_lowercase().contains("dingdingding"))
        .cloned()
}

pub(crate) fn is_ghost_button_label(label: &str) -> bool {
    let l = label.to_lowercase();
    let excluded = [
        "craft",
        "exit",
        "end",
        "freezing",
        "emf",
        "uv",
        "orb",
        "evp",
        "spirit box",
        "rl ",
        "cpm",
        "unknown",
        "found",
        "missing",
        "discard",
        "loadout",
        "journal",
        "camera",
        "map",
        "button_",
    ];
    !excluded.iter().any(|bad| l.contains(bad))
}

/// Reproduce bug B09 end-to-end across a dedicated server and two clients:
/// Client A enters the truck, selects a ghost in Journal, holds Craft Repellent,
/// and hears `sounds/effects-dingdingding.ogg` via `FlatAudio`, while Client B
/// standing right outside the van hears nothing.
pub async fn run_repro_b09(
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

    // 1. Client A finds `van_entry` and enters the truck UI; Client B stays right outside.
    let p_a = client_a.perception().await?;
    let van_entry = p_a
        .visible_entities
        .iter()
        .find(|e| e.kind == "van_entry")
        .cloned()
        .context("client_a could not see van_entry at spawn")?;

    // Walk next to van_entry first using MoveTo, then interact directly once in range.
    let target_x = van_entry.position[0] + 1.0;
    let target_y = van_entry.position[1];
    let _ = client_a
        .act(&PlayerAction::MoveTo {
            x: target_x,
            y: target_y,
            z: None,
            run: Some(false),
        })
        .await?;

    let enter_deadline = Instant::now() + Duration::from_secs(15);
    let mut last_interact = Instant::now() - Duration::from_secs(5);
    loop {
        let p = client_a.perception().await?;
        if p.in_game_ui.as_deref() == Some("Truck")
            || p.player.as_ref().is_some_and(|pl| pl.in_truck)
        {
            break;
        }
        if Instant::now() >= enter_deadline {
            bail!(
                "timed out waiting for client_a to enter Truck UI; in_game_ui={:?} pos={:?}",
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
            let resp = client_a
                .act(&PlayerAction::Interact { entity_bits: None })
                .await?;
            eprintln!(
                "[repro-b09] interact close to van (dist={:.2}) -> ok={}",
                dist_to_van.unwrap_or(99.0),
                resp.ok
            );
            last_interact = Instant::now();
        } else if last_interact.elapsed() >= Duration::from_secs(4)
            && p.player.as_ref().is_none_or(|pl| pl.waypoint_count == 0)
        {
            let _ = client_a
                .act(&PlayerAction::MoveTo {
                    x: target_x,
                    y: target_y,
                    z: None,
                    run: Some(false),
                })
                .await?;
            eprintln!(
                "[repro-b09] re-moving toward van_entry stand spot ({:.1}, {:.1}); cur={:?}",
                target_x,
                target_y,
                p.player.as_ref().map(|pl| pl.position)
            );
            last_interact = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    // 2. Client A clicks the Journal tab.
    let journal_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some("Journal".to_string()),
            hold_secs: None,
        })
        .await?;
    ensure!(
        journal_resp.ok,
        "client_a failed to click Journal tab: {}",
        journal_resp.detail
    );
    tokio::time::sleep(Duration::from_millis(500)).await;

    // 3. Client A selects a ghost type in the Journal.
    let p_journal = client_a.perception().await?;
    eprintln!(
        "[repro-b09] journal truck_buttons: {:?}",
        p_journal
            .ui_buttons
            .iter()
            .filter(|b| b.kind == "truck_button")
            .map(|b| format!("{} (dis={})", b.label, b.disabled))
            .collect::<Vec<_>>()
    );
    let known_ghosts = [
        "bean sidhe",
        "dullahan",
        "leprechaun",
        "barghest",
        "widow",
        "ghoul",
        "afrit",
        "kappa",
        "tengu",
        "dybbuk",
        "phooka",
        "aswang",
        "bugbear",
        "boggart",
        "morag",
    ];
    let ghost_btn = p_journal
        .ui_buttons
        .iter()
        .find(|b| {
            let l = b.label.to_lowercase();
            b.kind == "truck_button" && !b.disabled && known_ghosts.iter().any(|g| l.contains(g))
        })
        .cloned()
        .or_else(|| {
            p_journal
                .ui_buttons
                .iter()
                .find(|b| {
                    b.kind == "truck_button" && !b.disabled && is_ghost_button_label(&b.label)
                })
                .cloned()
        });

    let Some(ghost_btn) = ghost_btn else {
        let btns: Vec<String> = p_journal
            .ui_buttons
            .iter()
            .map(|b| format!("{} ({}, disabled={})", b.label, b.kind, b.disabled))
            .collect();
        bail!("no ghost button found in Journal UI; buttons={:?}", btns);
    };

    eprintln!("[repro-b09] clicking ghost button '{}'", ghost_btn.label);
    let pick_ghost_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(ghost_btn.entity_bits),
            label: None,
            hold_secs: None,
        })
        .await?;
    ensure!(
        pick_ghost_resp.ok,
        "client_a failed to click ghost button '{}': {}",
        ghost_btn.label,
        pick_ghost_resp.detail
    );

    // Wait up to 4s for server roundtrip to enable Craft Repellent.
    let craft_deadline = Instant::now() + Duration::from_secs(4);
    let craft_btn = loop {
        let p_craft = client_a.perception().await?;
        if let Some(btn) = p_craft.ui_buttons.iter().find(|b| {
            let l = b.label.to_lowercase();
            b.kind == "truck_button" && l.contains("craft") && !b.disabled
        }) {
            break btn.clone();
        }
        if Instant::now() >= craft_deadline {
            let btns: Vec<String> = p_craft
                .ui_buttons
                .iter()
                .filter(|b| b.kind == "truck_button")
                .map(|b| format!("{} (disabled={})", b.label, b.disabled))
                .collect();
            bail!(
                "Craft button stayed disabled after selecting '{}'; truck_buttons={:?}",
                ghost_btn.label,
                btns
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    // 4. Wait until both clients finish any active walkie voice lines, plus a 3.0s tail clear.
    let walkie_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (pa, pb) = tokio::try_join!(client_a.perception(), client_b.perception())?;
        if pa.walkie_active.is_none() && pb.walkie_active.is_none() {
            break;
        }
        if Instant::now() >= walkie_deadline {
            bail!(
                "timed out waiting for walkie_active to clear (client_a={:?}, client_b={:?})",
                pa.walkie_active,
                pb.walkie_active
            );
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;

    // Record audio timestamps on both clients, then hold Craft Repellent for 1.3s.
    let (before_a, before_b) = tokio::try_join!(client_a.perception(), client_b.perception())?;
    let before_ts_a = max_audio_ts(&before_a);
    let before_ts_b = max_audio_ts(&before_b);

    let craft_resp = client_a
        .act(&PlayerAction::ClickButton {
            entity_bits: Some(craft_btn.entity_bits),
            label: None,
            hold_secs: Some(1.3),
        })
        .await?;
    ensure!(
        craft_resp.ok,
        "client_a failed to hold Craft button: {}",
        craft_resp.detail
    );

    // Wait 2.8s so the full 1.1s `effects-dingdingding.ogg` chime finishes playing inside the 3.0s AudioCaptureRingBuffer window.
    tokio::time::sleep(Duration::from_millis(2800)).await;

    // 5. Capture screenshots + tight 3.0s Firewheel audio & spectrograms simultaneously on both clients.
    let shot_a_path = artifacts_dir.join("b09_client_a_truck.png");
    let shot_b_path = artifacts_dir.join("b09_client_b_outside.png");
    let audio_a_req = AudioSnapRequest {
        seconds: 3.0,
        ogg_path: artifacts_dir
            .join("b09_client_a_audio.ogg")
            .to_string_lossy()
            .into_owned(),
        spectrogram_path: Some(
            artifacts_dir
                .join("b09_client_a_spectrogram.png")
                .to_string_lossy()
                .into_owned(),
        ),
        wav_path: None,
    };
    let audio_b_req = AudioSnapRequest {
        seconds: 3.0,
        ogg_path: artifacts_dir
            .join("b09_client_b_audio.ogg")
            .to_string_lossy()
            .into_owned(),
        spectrogram_path: Some(
            artifacts_dir
                .join("b09_client_b_spectrogram.png")
                .to_string_lossy()
                .into_owned(),
        ),
        wav_path: None,
    };

    let (shot_a, shot_b, snap_a, snap_b) = tokio::try_join!(
        client_a.screenshot(&shot_a_path),
        client_b.screenshot(&shot_b_path),
        client_a.audio_snap(&audio_a_req),
        client_b.audio_snap(&audio_b_req),
    )?;

    let client_a_chime_1975hz_dbfs = band_peak_dbfs(Path::new(&snap_a.ogg_path), 1974.6, 0.2)?;
    let client_b_chime_1975hz_dbfs = band_peak_dbfs(Path::new(&snap_b.ogg_path), 1974.6, 0.2)?;
    let chime_1975hz_delta_db = client_a_chime_1975hz_dbfs - client_b_chime_1975hz_dbfs;

    let client_a_chime_990hz_dbfs = band_peak_dbfs(Path::new(&snap_a.ogg_path), 990.2, 0.2)?;
    let client_b_chime_990hz_dbfs = band_peak_dbfs(Path::new(&snap_b.ogg_path), 990.2, 0.2)?;
    let chime_990hz_delta_db = client_a_chime_990hz_dbfs - client_b_chime_990hz_dbfs;

    let final_a = client_a.perception().await?;
    let final_b = client_b.perception().await?;

    let a_ding = find_ding_event(&final_a, before_ts_a);
    let b_ding = find_ding_event(&final_b, before_ts_b);
    let client_a_heard_ding = a_ding.is_some();
    let client_b_heard_ding = b_ding.is_some();
    let bug_b09_reproduced = client_a_heard_ding && !client_b_heard_ding;

    cluster.assert_all_logs_clean()?;

    let summary = json!({
        "bug": "B09",
        "selected_ghost_button": ghost_btn.label,
        "craft_button": craft_btn.label,
        "client_a_pos": final_a.player.as_ref().map(|p| p.position),
        "client_b_pos": final_b.player.as_ref().map(|p| p.position),
        "client_a_in_game_ui": final_a.in_game_ui,
        "client_b_in_game_ui": final_b.in_game_ui,
        "client_a_heard_ding": client_a_heard_ding,
        "client_b_heard_ding": client_b_heard_ding,
        "client_a_ding_event": a_ding,
        "client_b_ding_event": b_ding,
        "client_a_recent_audio_tail": final_a.recent_audio.iter().rev().take(6).collect::<Vec<_>>(),
        "client_b_recent_audio_tail": final_b.recent_audio.iter().rev().take(6).collect::<Vec<_>>(),
        "client_a_audio_snap": snap_a,
        "client_b_audio_snap": snap_b,
        "peak_dbfs_delta": snap_a.peak_dbfs - snap_b.peak_dbfs,
        "rms_dbfs_delta": snap_a.rms_dbfs - snap_b.rms_dbfs,
        "client_a_chime_1975hz_dbfs": client_a_chime_1975hz_dbfs,
        "client_b_chime_1975hz_dbfs": client_b_chime_1975hz_dbfs,
        "chime_1975hz_delta_db": chime_1975hz_delta_db,
        "client_a_chime_990hz_dbfs": client_a_chime_990hz_dbfs,
        "client_b_chime_990hz_dbfs": client_b_chime_990hz_dbfs,
        "chime_990hz_delta_db": chime_990hz_delta_db,
        "asset_finding": "assets/sounds/effects-dingdingding.ogg is mastered at -30.4 dB peak / -42.9 dB mean (-38.15 dB peak / -50.65 dB mean after -7.75 dB Effects scaling), making it quieter than outdoor ambient peaks.",
        "screenshots": {
            "client_a": shot_a,
            "client_b": shot_b,
        },
        "bug_b09_reproduced": bug_b09_reproduced,
        "logs_clean": true,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);

    drop(cluster);

    ensure!(
        client_a_heard_ding,
        "expected client_a to hear effects-dingdingding.ogg after holding Craft Repellent"
    );
    ensure!(
        bug_b09_reproduced,
        "expected B09 to reproduce (client_a heard ding, client_b did not), but client_b_heard_ding={}",
        client_b_heard_ding
    );
    ensure!(
        chime_1975hz_delta_db >= 6.0,
        "expected chime_1975hz_delta_db >= 6.0 dB, got {:.2} dB (client_a={:.2} dBFS, client_b={:.2} dBFS)",
        chime_1975hz_delta_db,
        client_a_chime_1975hz_dbfs,
        client_b_chime_1975hz_dbfs
    );

    Ok(())
}
