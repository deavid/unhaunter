use crate::client::AgentClient;
use crate::process::{ManagedProcess, assert_no_panics};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::time::{Duration, Instant};
use unagent_core::{
    AudioSnapRequest, AutopilotGoal, PlayerAction, TimeControlRequest, TimelineEvent,
};

async fn wait_for_button(client: &AgentClient, needle: &str, timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    let needle_lower = needle.to_lowercase();
    loop {
        if let Ok(p) = client.perception().await
            && let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains(&needle_lower))
        {
            return Ok(btn.label.clone());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for button containing '{needle}'");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn wait_for_ingame(client: &AgentClient, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(p) = client.perception().await
            && p.ui_context == "InGame"
            && p.simulation_state == "Ready"
            && p.player.is_some()
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for InGame Ready");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

fn count_sfx_matching(entries: &[unagent_core::TimelineEntry], needle: &str) -> u32 {
    entries
        .iter()
        .filter_map(|e| match &e.event {
            TimelineEvent::SfxBurst {
                sound_file, count, ..
            } if sound_file.contains(needle) => Some(*count),
            _ => None,
        })
        .sum()
}

/// End-to-end verification for Spec 05 (Mundane House Soundscape & Ghost Vocal Restraint):
/// 1. Stationary player emits zero `footstep_` sounds.
/// 2. Moving into a named room emits `third_party_cc0/sounds/footstep_` sounds.
/// 3. Indoor dwell (fast-forwarded via POST /time) emits at least one `third_party_cc0/sounds/house_` sound.
/// 4. Zero AssetServer load errors, zero missing-reverb warnings, zero panics.
pub async fn run_verify_soundscape(
    artifacts_dir: &Path,
    agent_port: u16,
    game_bin: &Path,
) -> Result<()> {
    std::fs::create_dir_all(artifacts_dir)?;
    let log_path = artifacts_dir.join("soundscape_client.log");
    let uuid_file = artifacts_dir.join("soundscape_id.txt");
    crate::process::write_uuid_file(&uuid_file)?;

    let repo_root = std::env::current_dir()?;
    let asset_root = repo_root.to_string_lossy().into_owned();
    let args = vec![
        "-a".to_string(),
        "-s".to_string(),
        "-screen 0 1280x800x24".to_string(),
        game_bin.to_string_lossy().into_owned(),
        "--installation-id-file".to_string(),
        uuid_file.to_string_lossy().into_owned(),
        "--agent-port".to_string(),
        agent_port.to_string(),
        "--agent-audio-capture".to_string(),
    ];

    println!("[verify-soundscape] Launching Solo unhaunter_game on agent_port={agent_port}");
    let _proc = ManagedProcess::spawn_with_options(
        "soundscape_client",
        "xvfb-run",
        &args,
        &log_path,
        Some(&repo_root),
        &[
            (
                "RUST_LOG",
                "warn,unaudiobg_plugin=info,unlocomotion_plugin=debug,bevy_asset=warn",
            ),
            ("BEVY_ASSET_ROOT", asset_root.as_str()),
        ],
    )?;
    let client = AgentClient::new(agent_port);
    client
        .wait_health(Duration::from_secs(60))
        .await
        .context("health check failed")?;

    let _initial_campaign = wait_for_button(&client, "Campaign", Duration::from_secs(30)).await?;
    let campaign_deadline = Instant::now() + Duration::from_secs(30);
    let shed_label = loop {
        if let Ok(p) = client.perception().await {
            if let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains("the whispering shed"))
            {
                break btn.label.clone();
            }
            if let Some(btn) = p
                .ui_buttons
                .iter()
                .find(|b| !b.disabled && b.label.to_lowercase().contains("campaign"))
            {
                let _ = client
                    .act(&PlayerAction::ClickButton {
                        entity_bits: None,
                        label: Some(btn.label.clone()),
                        hold_secs: None,
                    })
                    .await?;
            }
        }

        let poll_timeout = campaign_deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(1500));
        if poll_timeout.is_zero() {
            bail!("timed out waiting for 'The Whispering Shed' after clicking 'Campaign'");
        }
        if let Ok(label) = wait_for_button(&client, "The Whispering Shed", poll_timeout).await {
            break label;
        }
        if Instant::now() >= campaign_deadline {
            bail!("timed out waiting for 'The Whispering Shed' after clicking 'Campaign'");
        }
    };
    client
        .act(&PlayerAction::ClickButton {
            entity_bits: None,
            label: Some(shed_label),
            hold_secs: None,
        })
        .await?;

    wait_for_ingame(&client, Duration::from_secs(45)).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    // 1. Stationary check: zero footsteps while standing still.
    let tl_stationary = client.timeline(Some(0)).await?;
    let still_steps = count_sfx_matching(&tl_stationary.entries, "footstep_");
    ensure!(
        still_steps == 0,
        "expected 0 footstep sounds while stationary, got {still_steps}"
    );
    println!("[verify-soundscape] Stationary check OK (0 footsteps)");

    // 1b. Continuous-mode footstep spectrogram capture (~6s walk, ~3.8s sprint, ~2.2s standing still)
    // in open yard space near spawn so the player never stalls on indoor walls.
    println!("[verify-soundscape] Recording continuous walk -> sprint -> idle footstep cadence...");
    for dx in [1.0_f32, -1.0, 1.0, -1.0] {
        let _ = client
            .act(&PlayerAction::MoveDirection {
                dx,
                dy: 0.0,
                run: Some(false),
                duration_secs: 1.5,
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    for dx in [1.0_f32, -1.0, 1.0, -1.0] {
        let _ = client
            .act(&PlayerAction::MoveDirection {
                dx,
                dy: 0.0,
                run: Some(true),
                duration_secs: 0.95,
            })
            .await?;
        tokio::time::sleep(Duration::from_millis(950)).await;
    }
    let _ = client.act(&PlayerAction::Stop).await?;
    tokio::time::sleep(Duration::from_millis(2200)).await;

    let cadence_ogg = artifacts_dir.join("footsteps_cadence.ogg");
    let cadence_wav = artifacts_dir.join("footsteps_cadence.wav");
    let cadence_png = artifacts_dir.join("footsteps_spectrogram.png");
    let cadence_snap = client
        .audio_snap(&AudioSnapRequest {
            seconds: 12.5,
            ogg_path: cadence_ogg.to_string_lossy().into_owned(),
            spectrogram_path: None,
            wav_path: Some(cadence_wav.to_string_lossy().into_owned()),
        })
        .await?;
    println!(
        "[verify-soundscape] Cadence snap: dur={:.2}s peak={:.1}dBFS rms={:.1}dBFS non_silent={}",
        cadence_snap.duration_secs,
        cadence_snap.peak_dbfs,
        cadence_snap.rms_dbfs,
        cadence_snap.non_silent
    );
    let ff_status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            cadence_wav.to_string_lossy().as_ref(),
            "-lavfi",
            "showspectrumpic=s=1280x512:mode=combined:legend=1",
            cadence_png.to_string_lossy().as_ref(),
        ])
        .status()
        .context("failed to run ffmpeg showspectrumpic")?;
    ensure!(
        ff_status.success(),
        "ffmpeg showspectrumpic failed: {ff_status}"
    );
    println!(
        "[verify-soundscape] Rendered spectrogram {}",
        cadence_png.display()
    );

    // 2. Walk into a named room -> must emit footsteps.
    let _ = client
        .set_autopilot(&AutopilotGoal::ExploreHouse {
            target_rooms: Some(1),
            max_duration_secs: Some(30.0),
            return_to_truck: false,
        })
        .await?;
    let room_deadline = Instant::now() + Duration::from_secs(32);
    let room_name = loop {
        let p = client.perception().await?;
        if p.player.as_ref().is_some_and(|pl| pl.room.is_some()) {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let p2 = client.perception().await?;
            if let Some(room) = p2.player.as_ref().and_then(|pl| pl.room.clone()) {
                let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
                let _ = client.act(&PlayerAction::Stop).await;
                break room;
            }
        }
        if Instant::now() >= room_deadline {
            let _ = client.set_autopilot(&AutopilotGoal::Idle).await;
            bail!("timed out entering a named room");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    tokio::time::sleep(Duration::from_millis(600)).await;

    let tl_after_walk = client.timeline(Some(0)).await?;
    let walk_steps = count_sfx_matching(&tl_after_walk.entries, "third_party_cc0/sounds/footstep_");
    println!("[verify-soundscape] Entered room '{room_name}'; footsteps recorded={walk_steps}");
    ensure!(
        walk_steps > 0,
        "expected footstep SFX after walking into '{room_name}', got 0"
    );

    // 3. Dwell indoors at 4x speed until >= 50 virtual seconds elapse (cap 70s real for slow llvmpipe).
    let start_mission_secs = tl_after_walk.mission_secs;
    let p_dwell_start = client.perception().await?;
    let in_room_start = p_dwell_start.player.as_ref().and_then(|pl| pl.room.clone());
    println!(
        "[verify-soundscape] Starting indoor dwell in {in_room_start:?} at mission_secs={start_mission_secs:.1}s"
    );
    let _ = client
        .time_control(&TimeControlRequest::SetSpeed { speed: 4.0 })
        .await?;
    let dwell_deadline = Instant::now() + Duration::from_secs(70);
    let (house_count, heard_house_files, end_mission_secs) = loop {
        let tl = client.timeline(Some(0)).await?;
        let house_files: Vec<String> = tl
            .entries
            .iter()
            .filter_map(|e| match &e.event {
                TimelineEvent::SfxBurst { sound_file, .. }
                    if sound_file.contains("third_party_cc0/sounds/house_") =>
                {
                    Some(sound_file.clone())
                }
                _ => None,
            })
            .collect();
        let hc = count_sfx_matching(&tl.entries, "third_party_cc0/sounds/house_");
        if hc > 0 {
            break (hc, house_files, tl.mission_secs);
        }
        let elapsed_virtual = tl.mission_secs - start_mission_secs;
        if Instant::now() >= dwell_deadline || elapsed_virtual >= 60.0 {
            let p_end = client.perception().await.ok();
            let room_end = p_end
                .as_ref()
                .and_then(|p| p.player.as_ref().and_then(|pl| pl.room.clone()));
            let _ = client
                .time_control(&TimeControlRequest::SetSpeed { speed: 1.0 })
                .await;
            bail!(
                "timed out waiting for mundane house_* sound during indoor dwell (virtual_elapsed={elapsed_virtual:.1}s room_start={in_room_start:?} room_end={room_end:?} entries={})",
                tl.total_entries
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let _ = client
        .time_control(&TimeControlRequest::SetSpeed { speed: 1.0 })
        .await?;
    println!(
        "[verify-soundscape] Mundane house_* sounds recorded={house_count} after {:.1}s virtual: {:?}",
        end_mission_secs - start_mission_secs,
        heard_house_files
    );

    // 4. Audio snap check.
    let ogg_path = artifacts_dir.join("soundscape_snap.ogg");
    let snap = client
        .audio_snap(&AudioSnapRequest {
            seconds: 3.0,
            ogg_path: ogg_path.to_string_lossy().into_owned(),
            spectrogram_path: None,
            wav_path: None,
        })
        .await?;
    println!(
        "[verify-soundscape] Audio snap: dur={:.2}s peak={:.1}dBFS rms={:.1}dBFS non_silent={}",
        snap.duration_secs, snap.peak_dbfs, snap.rms_dbfs, snap.non_silent
    );

    // 5. Log hygiene check: zero panics, zero AssetServer errors / missing third_party_cc0 reverbs.
    assert_no_panics(&log_path)?;
    let log_text = std::fs::read_to_string(&log_path).unwrap_or_default();
    let bad_lines: Vec<&str> = log_text
        .lines()
        .filter(|l| {
            (l.contains("third_party_cc0")
                && (l.contains("ERROR") || l.contains("Failed to load") || l.contains("missing")))
                || l.contains("AssetServer")
        })
        .collect();
    ensure!(
        bad_lines.is_empty(),
        "unexpected asset/reverb errors in log:\n{}",
        bad_lines.join("\n")
    );

    println!("[verify-soundscape] PASS!");
    Ok(())
}
